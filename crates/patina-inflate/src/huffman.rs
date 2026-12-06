//! Canonical Huffman decoding tables (RFC 1951 §3.2.2).
//!
//! Codes of up to [`FAST_BITS`] bits are resolved with one table lookup; longer codes fall back
//! to a bit-by-bit canonical walk (the method of zlib's `puff.c`). Tables are rebuilt in place,
//! so a [`Huffman`] never allocates after construction.

/// Bits resolved by the first-level lookup table.
const FAST_BITS: u32 = 10;
const FAST_SIZE: usize = 1 << FAST_BITS;
/// Longest code length DEFLATE allows.
const MAX_BITS: usize = 15;
/// Largest alphabet (literal/length, including the two reserved symbols 286 and 287).
const MAX_SYMBOLS: usize = 288;

/// Which alphabet a table encodes; decides which incomplete codes are acceptable.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    /// The code-length alphabet of a dynamic block header (must be complete).
    CodeLengths,
    /// The literal/length alphabet (must be complete).
    LitLen,
    /// The distance alphabet: RFC 1951 §3.2.7 allows a single code of one bit, or no codes.
    Distance,
}

/// Result of decoding one symbol from a bit buffer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Decoded {
    /// Symbol and the number of bits its code occupies.
    Sym(u16, u32),
    /// The available bits are a strict prefix of a longer code.
    NeedMore,
    /// No code matches (only possible for the incomplete distance codes RFC 1951 allows).
    Invalid,
}

/// A decoding table for one alphabet.
pub(crate) struct Huffman {
    /// Entry = `symbol << 4 | length` for codes of at most `FAST_BITS` bits, indexed by the
    /// bit-reversed code; 0 = longer code or no code.
    fast: [u16; FAST_SIZE],
    /// Number of codes of each length.
    count: [u16; MAX_BITS + 1],
    /// Symbols ordered by code (canonical order).
    symbol: [u16; MAX_SYMBOLS],
}

impl Huffman {
    /// An empty table (decodes nothing until [`Huffman::build`] succeeds).
    pub(crate) const fn new() -> Self {
        Self {
            fast: [0; FAST_SIZE],
            count: [0; MAX_BITS + 1],
            symbol: [0; MAX_SYMBOLS],
        }
    }

    /// Rebuild the table from per-symbol code lengths (0 = unused).
    ///
    /// Fails on over-subscribed sets, on lengths above 15, on more than 288 symbols, and on
    /// incomplete sets except the distance cases RFC 1951 permits.
    pub(crate) fn build(&mut self, lengths: &[u8], kind: Kind) -> Result<(), ()> {
        if lengths.len() > MAX_SYMBOLS {
            return Err(());
        }
        self.count = [0; MAX_BITS + 1];
        for &len in lengths {
            match self.count.get_mut(usize::from(len)) {
                Some(c) => *c += 1,
                None => return Err(()),
            }
        }
        self.count[0] = 0;

        // Kraft sum: `left` = number of unused codes at the current length.
        let mut left: i32 = 1;
        let mut used: u32 = 0;
        for len in 1..=MAX_BITS {
            left <<= 1;
            left -= i32::from(self.count[len]);
            used += u32::from(self.count[len]);
            if left < 0 {
                return Err(()); // over-subscribed
            }
        }
        if left > 0 {
            let allowed =
                kind == Kind::Distance && (used == 0 || (used == 1 && self.count[1] == 1));
            if !allowed {
                return Err(()); // incomplete
            }
        }

        // Canonical order: symbols sorted by (length, symbol).
        let mut offs = [0u16; MAX_BITS + 2];
        for len in 1..=MAX_BITS {
            offs[len + 1] = offs[len] + self.count[len];
        }
        // First canonical code of each length.
        let mut next_code = [0u32; MAX_BITS + 1];
        let mut code = 0u32;
        for (next, &prev_count) in next_code[1..].iter_mut().zip(&self.count) {
            code = (code + u32::from(prev_count)) << 1;
            *next = code;
        }

        self.fast = [0; FAST_SIZE];
        for (sym, &len) in lengths.iter().enumerate() {
            if len == 0 {
                continue;
            }
            let l = usize::from(len);
            let slot = usize::from(offs[l]);
            offs[l] += 1;
            // `sym < MAX_SYMBOLS` was checked above, so it fits in u16.
            let sym16 = sym as u16;
            if let Some(s) = self.symbol.get_mut(slot) {
                *s = sym16;
            }
            let c = next_code[l];
            next_code[l] += 1;
            if u32::from(len) <= FAST_BITS {
                let rev = (c.reverse_bits() >> (32 - u32::from(len))) as usize;
                let entry = (sym16 << 4) | u16::from(len);
                let mut i = rev;
                while i < FAST_SIZE {
                    self.fast[i] = entry;
                    i += 1 << l;
                }
            }
        }
        Ok(())
    }

    /// Decode one symbol from the low `avail` bits of `bits` (bits above `avail` must be zero).
    #[inline(always)]
    pub(crate) fn decode(&self, bits: u64, avail: u32) -> Decoded {
        let e = self.fast[(bits as usize) & (FAST_SIZE - 1)];
        if e != 0 {
            let len = u32::from(e & 15);
            return if len <= avail {
                Decoded::Sym(e >> 4, len)
            } else {
                Decoded::NeedMore
            };
        }
        self.decode_slow(bits, avail)
    }

    /// Bit-by-bit canonical decode for codes longer than `FAST_BITS` (and for invalid codes).
    #[inline(never)]
    fn decode_slow(&self, bits: u64, avail: u32) -> Decoded {
        let mut code: i32 = 0; // bits read so far, MSB-first
        let mut first: i32 = 0; // first code of the current length
        let mut index: i32 = 0; // index of that code in `symbol`
        for len in 1..=MAX_BITS as u32 {
            if len > avail {
                return Decoded::NeedMore;
            }
            code |= ((bits >> (len - 1)) & 1) as i32;
            let count = i32::from(self.count[len as usize]);
            if code - first < count {
                let at = index + code - first;
                return match usize::try_from(at).ok().and_then(|i| self.symbol.get(i)) {
                    Some(&s) => Decoded::Sym(s, len),
                    None => Decoded::Invalid,
                };
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        Decoded::Invalid
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(lengths: &[u8], kind: Kind) -> Huffman {
        let mut h = Huffman::new();
        assert_eq!(h.build(lengths, kind), Ok(()));
        h
    }

    #[test]
    fn rfc_example_codes() {
        // RFC 1951 §3.2.2 example: lengths (3,3,3,3,3,2,4,4) for A..H.
        let h = table(&[3, 3, 3, 3, 3, 2, 4, 4], Kind::LitLen);
        // F = 00 (2 bits), A = 010, H = 1111. Codes are read MSB-first, so reverse them.
        assert_eq!(h.decode(0b00, 2), Decoded::Sym(5, 2));
        assert_eq!(h.decode(0b010, 3), Decoded::Sym(0, 3));
        assert_eq!(h.decode(0b1111, 4), Decoded::Sym(7, 4));
        assert_eq!(h.decode(0b11, 2), Decoded::NeedMore);
    }

    #[test]
    fn long_codes_use_slow_path() {
        // Lengths 1,2,...,14,15,15: complete, with codes longer than FAST_BITS.
        let mut lengths: Vec<u8> = (1..=15).collect();
        lengths.push(15);
        let h = table(&lengths, Kind::LitLen);
        // Symbol 15 (the second 15-bit code) is fifteen 1-bits.
        assert_eq!(h.decode(0x7fff, 15), Decoded::Sym(15, 15));
        assert_eq!(h.decode(0x7fff, 14), Decoded::NeedMore);
        // Symbol 12 = twelve 1-bits followed by 0 (13 bits); bit 12 is the 0.
        assert_eq!(h.decode(0x0fff, 13), Decoded::Sym(12, 13));
    }

    #[test]
    fn over_subscribed_and_incomplete() {
        let mut h = Huffman::new();
        assert_eq!(h.build(&[1, 1, 1], Kind::LitLen), Err(()));
        assert_eq!(h.build(&[1, 2], Kind::LitLen), Err(()));
        assert_eq!(h.build(&[1], Kind::LitLen), Err(()));
        assert_eq!(h.build(&[1], Kind::CodeLengths), Err(()));
        assert_eq!(h.build(&[0, 0], Kind::LitLen), Err(()));
        assert_eq!(h.build(&[16], Kind::LitLen), Err(()));
        // Distance: one 1-bit code or no codes are allowed; one 2-bit code is not.
        assert_eq!(h.build(&[0, 1], Kind::Distance), Ok(()));
        assert_eq!(h.decode(0, 1), Decoded::Sym(1, 1));
        assert_eq!(h.decode(1, 15), Decoded::Invalid);
        assert_eq!(h.build(&[0, 0], Kind::Distance), Ok(()));
        assert_eq!(h.decode(0, 15), Decoded::Invalid);
        assert_eq!(h.build(&[2], Kind::Distance), Err(()));
    }
}
