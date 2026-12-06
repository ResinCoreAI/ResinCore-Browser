//! Deterministic, non-cryptographic hashing (phase-1 design §4.3).
//!
//! There is no random seed: benchmark and allocation results must be reproducible. Tables keyed
//! by untrusted input (dynamic atoms) defend against collision flooding with probe and size
//! limits, not with a secret seed.
//!
//! [`hash_bytes`] and [`displace`] are shared by the runtime and by `cargo xtask gen atoms`, so
//! the perfect-hash tables built by the generator are looked up with exactly the same functions.

use core::hash::{BuildHasherDefault, Hasher};

const C1: u32 = 0xcc9e_2d51;
const C2: u32 = 0x1b87_3593;
const GOLDEN: u32 = 0x9e37_79b9;

/// Final avalanche step of MurmurHash3 (every input bit affects every output bit).
#[inline]
pub const fn fmix32(mut h: u32) -> u32 {
    h ^= h >> 16;
    h = h.wrapping_mul(0x85eb_ca6b);
    h ^= h >> 13;
    h = h.wrapping_mul(0xc2b2_ae35);
    h ^= h >> 16;
    h
}

#[inline]
const fn mix_block(h: u32, k: u32) -> u32 {
    let k = k.wrapping_mul(C1).rotate_left(15).wrapping_mul(C2);
    (h ^ k)
        .rotate_left(13)
        .wrapping_mul(5)
        .wrapping_add(0xe654_6b64)
}

/// 32-bit hash of `bytes` (MurmurHash3 x86_32 structure) with an explicit `seed`.
///
/// Deterministic across runs and platforms.
pub fn hash_bytes(seed: u32, bytes: &[u8]) -> u32 {
    let mut h = seed;
    let mut blocks = bytes.chunks_exact(4);
    for b in &mut blocks {
        let k = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        h = mix_block(h, k);
    }
    let mut tail = 0u32;
    for (i, &b) in blocks.remainder().iter().enumerate() {
        tail |= u32::from(b) << (8 * i);
    }
    if !blocks.remainder().is_empty() {
        h ^= tail.wrapping_mul(C1).rotate_left(15).wrapping_mul(C2);
    }
    h ^= bytes.len() as u32;
    fmix32(h)
}

/// Second level of the static-atom perfect hash: the slot hash of a key whose first-level hash
/// is `h`, given its bucket's displacement `d`.
///
/// The generator searches for a `d` per bucket so that all keys of the bucket land in free
/// slots; the runtime computes the same value. Lookup therefore costs one string hash.
#[inline]
pub const fn displace(h: u32, d: u16) -> u32 {
    fmix32(h ^ (d as u32 + 1).wrapping_mul(GOLDEN))
}

/// A fast [`Hasher`] for in-process hash maps keyed by trusted data (ids, static atoms).
///
/// Not collision resistant; do not key it by untrusted input without a size limit.
#[derive(Clone, Copy, Debug, Default)]
pub struct FastHasher {
    state: u64,
}

const K64: u64 = 0x517c_c1b7_2722_0a95;

impl FastHasher {
    #[inline]
    fn add(&mut self, word: u64) {
        self.state = (self.state.rotate_left(5) ^ word).wrapping_mul(K64);
    }
}

impl Hasher for FastHasher {
    #[inline]
    fn finish(&self) -> u64 {
        // Fold the high bits down so that `hash % small_power_of_two` sees all of them.
        let s = self.state;
        s ^ (s >> 32)
    }

    fn write(&mut self, bytes: &[u8]) {
        let mut words = bytes.chunks_exact(8);
        for w in &mut words {
            self.add(u64::from_le_bytes([
                w[0], w[1], w[2], w[3], w[4], w[5], w[6], w[7],
            ]));
        }
        let mut tail = 0u64;
        for (i, &b) in words.remainder().iter().enumerate() {
            tail |= u64::from(b) << (8 * i);
        }
        self.add(tail ^ ((bytes.len() as u64) << 56));
    }

    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.add(u64::from(i));
    }

    #[inline]
    fn write_u16(&mut self, i: u16) {
        self.add(u64::from(i));
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.add(u64::from(i));
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.add(i);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.add(i as u64);
    }
}

/// `BuildHasher` for [`FastHasher`], e.g. `HashMap<K, V, BuildFastHasher>`.
pub type BuildFastHasher = BuildHasherDefault<FastHasher>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_is_deterministic_and_seeded() {
        assert_eq!(hash_bytes(0, b"div"), hash_bytes(0, b"div"));
        assert_ne!(hash_bytes(0, b"div"), hash_bytes(1, b"div"));
        assert_ne!(hash_bytes(0, b"div"), hash_bytes(0, b"dia"));
        assert_ne!(hash_bytes(0, b""), hash_bytes(0, b"\0"));
        // Every tail length.
        let s = b"abcdefgh";
        let mut seen = std::collections::HashSet::new();
        for n in 0..=s.len() {
            assert!(seen.insert(hash_bytes(7, &s[..n])));
        }
    }

    #[test]
    fn known_vector() {
        // MurmurHash3 x86_32 reference values.
        assert_eq!(hash_bytes(0, b""), 0);
        assert_eq!(hash_bytes(1, b""), 0x514e_28b7);
        assert_eq!(hash_bytes(0, b"test"), 0xba6b_d213);
        assert_eq!(hash_bytes(0, b"Hello, world!"), 0xc036_3e43);
    }

    #[test]
    fn displace_spreads() {
        let h = hash_bytes(0, b"x");
        assert_ne!(displace(h, 0), displace(h, 1));
    }

    #[test]
    fn fast_hasher_differs() {
        let mut a = FastHasher::default();
        a.write(b"hello");
        let mut b = FastHasher::default();
        b.write(b"hellp");
        assert_ne!(a.finish(), b.finish());
        let mut c = FastHasher::default();
        c.write_u32(1);
        let mut d = FastHasher::default();
        d.write_u32(2);
        assert_ne!(c.finish(), d.finish());
    }
}
