//! CRC-32 (gzip, ISO 3309 polynomial) and Adler-32 (zlib).

/// Reflected CRC-32 polynomial.
const POLY: u32 = 0xEDB8_8320;

/// Slicing-by-8 tables, built at compile time (8 KiB of static data, no allocation).
static CRC_TABLES: [[u32; 256]; 8] = build_crc_tables();

const fn build_crc_tables() -> [[u32; 256]; 8] {
    let mut t = [[0u32; 256]; 8];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { POLY ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        t[0][i] = c;
        i += 1;
    }
    let mut i = 0;
    while i < 256 {
        let mut s = 1;
        while s < 8 {
            let prev = t[s - 1][i];
            t[s][i] = (prev >> 8) ^ t[0][(prev & 0xff) as usize];
            s += 1;
        }
        i += 1;
    }
    t
}

/// Update a CRC-32 (the gzip checksum) with `bytes`.
///
/// `seed` is the CRC of the data so far; use `0` to start. Chaining holds:
/// `crc32(crc32(0, a), b) == crc32(0, a ++ b)`. `crc32(0, b"123456789") == 0xCBF4_3926`.
pub fn crc32(seed: u32, bytes: &[u8]) -> u32 {
    let t = &CRC_TABLES;
    let mut c = !seed;
    let mut chunks = bytes.chunks_exact(8);
    for ch in &mut chunks {
        let lo = u32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]) ^ c;
        let hi = u32::from_le_bytes([ch[4], ch[5], ch[6], ch[7]]);
        c = t[7][(lo & 0xff) as usize]
            ^ t[6][((lo >> 8) & 0xff) as usize]
            ^ t[5][((lo >> 16) & 0xff) as usize]
            ^ t[4][(lo >> 24) as usize]
            ^ t[3][(hi & 0xff) as usize]
            ^ t[2][((hi >> 8) & 0xff) as usize]
            ^ t[1][((hi >> 16) & 0xff) as usize]
            ^ t[0][(hi >> 24) as usize];
    }
    for &b in chunks.remainder() {
        c = (c >> 8) ^ t[0][((c ^ u32::from(b)) & 0xff) as usize];
    }
    !c
}

/// Largest prime below 2^16.
const ADLER_MOD: u32 = 65521;
/// Bytes that can be summed before `b` could overflow a u32 (zlib's `NMAX`).
const ADLER_NMAX: usize = 5552;

/// Update an Adler-32 (the zlib checksum) with `bytes`.
///
/// `seed` is the checksum of the data so far; use `1` to start (zlib convention). Chaining
/// holds: `adler32(adler32(1, a), b) == adler32(1, a ++ b)`.
/// `adler32(1, b"Wikipedia") == 0x11E6_0398`.
pub fn adler32(seed: u32, bytes: &[u8]) -> u32 {
    let mut a = seed & 0xffff;
    let mut b = seed >> 16;
    for chunk in bytes.chunks(ADLER_NMAX) {
        for &x in chunk {
            a += u32::from(x);
            b += a;
        }
        a %= ADLER_MOD;
        b %= ADLER_MOD;
    }
    (b << 16) | a
}
