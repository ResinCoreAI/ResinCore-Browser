//! PNG writer with stored (uncompressed) deflate blocks (phase-2 design §8.2, ADR 0019).

use crate::canvas::{Canvas, MAX_CANVAS_SIDE, unpack, unpremul};

/// Largest payload of one stored deflate block.
const STORED_MAX: usize = 65535;

const fn crc_table() -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut n = 0;
    while n < 256 {
        let mut c = n as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        t[n] = c;
        n += 1;
    }
    t
}

static CRC_TABLE: [u32; 256] = crc_table();

fn crc_update(mut crc: u32, data: &[u8]) -> u32 {
    for &b in data {
        crc = CRC_TABLE[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc
}

/// CRC-32 (ISO 3309, as PNG uses it).
pub fn crc32(data: &[u8]) -> u32 {
    crc_update(0xFFFF_FFFF, data) ^ 0xFFFF_FFFF
}

/// Running Adler-32.
struct Adler {
    a: u32,
    b: u32,
}

impl Adler {
    fn update(&mut self, data: &[u8]) {
        // 5552 is the largest n with 255 n (n + 1) / 2 + (n + 1)(65520) < 2^32.
        for chunk in data.chunks(5552) {
            for &x in chunk {
                self.a += x as u32;
                self.b += self.a;
            }
            self.a %= 65521;
            self.b %= 65521;
        }
    }
    fn value(&self) -> u32 {
        (self.b << 16) | self.a
    }
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(out.get(start..).unwrap_or(&[]));
    out.extend_from_slice(&crc.to_be_bytes());
}

/// Appends `canvas` to `out` as an 8-bit RGBA PNG (straight alpha, filter 0, one zlib stream
/// of stored blocks). Pixels are un-premultiplied with integer rounding; missing pixels (a
/// short `pixels`) are written transparent. A canvas with zero width or height appends
/// nothing (PNG has no empty images); sides above 16384 px are cut to 16384.
pub fn encode_png(canvas: &Canvas, out: &mut Vec<u8>) {
    let w = canvas.width.min(MAX_CANVAS_SIDE) as usize;
    let h = canvas.height.min(MAX_CANVAS_SIDE) as usize;
    if w == 0 || h == 0 {
        return;
    }
    let stride = canvas.width as usize;
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // depth 8, RGBA, deflate, filter 0, no interlace
    chunk(out, b"IHDR", &ihdr);

    // Raw scanlines: filter byte 0 then RGBA.
    let row_len = 1 + 4 * w;
    let raw_len = row_len * h;
    let blocks = raw_len.div_ceil(STORED_MAX).max(1);
    let mut z = Vec::with_capacity(2 + raw_len + 5 * blocks + 4);
    z.extend_from_slice(&[0x78, 0x01]); // deflate, 32 KiB window, no dictionary, level 0
    let mut adler = Adler { a: 1, b: 0 };
    let mut block = Vec::with_capacity(STORED_MAX);
    let mut remaining = raw_len;
    let mut flush = |block: &mut Vec<u8>, z: &mut Vec<u8>, remaining: &mut usize| {
        *remaining -= block.len();
        let last = *remaining == 0;
        z.push(u8::from(last));
        let len = block.len() as u16;
        z.extend_from_slice(&len.to_le_bytes());
        z.extend_from_slice(&(!len).to_le_bytes());
        z.extend_from_slice(block);
        adler.update(block);
        block.clear();
    };
    let mut push = |byte: u8, block: &mut Vec<u8>, z: &mut Vec<u8>, remaining: &mut usize| {
        block.push(byte);
        if block.len() == STORED_MAX {
            flush(block, z, remaining);
        }
    };
    for y in 0..h {
        push(0, &mut block, &mut z, &mut remaining);
        for x in 0..w {
            let p = canvas.pixels.get(y * stride + x).copied().unwrap_or(0);
            let (a, r, g, b) = unpack(p);
            for byte in [unpremul(r, a), unpremul(g, a), unpremul(b, a), a as u8] {
                push(byte, &mut block, &mut z, &mut remaining);
            }
        }
    }
    if !block.is_empty() {
        flush(&mut block, &mut z, &mut remaining);
    }
    z.extend_from_slice(&adler.value().to_be_bytes());

    // IDAT chunks of at most 1 MiB keep each chunk length small.
    for part in z.chunks(1 << 20) {
        chunk(out, b"IDAT", part);
    }
    chunk(out, b"IEND", &[]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_of_iend() {
        assert_eq!(crc32(b"IEND"), 0xAE42_6082);
    }

    #[test]
    fn adler_known_value() {
        let mut a = Adler { a: 1, b: 0 };
        a.update(b"Wikipedia");
        assert_eq!(a.value(), 0x11E6_0398);
    }
}
