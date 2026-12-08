//! Prefix codes (RFC 7932 §3): reading simple and complex code descriptions and decoding
//! symbols through two-level lookup tables.
//!
//! All trees of a meta-block live in one `Vec<u32>` arena ([`Tables`]); a [`Tree`] is an offset
//! into it. An entry is either a symbol (`bits 0..16` the symbol, `16..24` the code length) or,
//! with [`LINK`] set, a pointer to a second-level table (`bits 0..16` its offset from the tree,
//! `16..24` its index bits). Codes are complete by construction (§3.5 space accounting), so every
//! entry a lookup can reach is filled.

use crate::BrotliError;
use crate::bits::Bits;

const LINK: u32 = 1 << 31;
/// Index bits of a first-level table at most.
const ROOT_BITS: u32 = 8;
/// Longest code length (RFC 7932 §3.5).
const MAX_LEN: usize = 15;

/// A tree inside a [`Tables`] arena.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Tree {
    start: u32,
    root: u32,
}

/// Arena of lookup tables.
#[derive(Default)]
pub(crate) struct Tables {
    pub(crate) entries: Vec<u32>,
}

impl Tables {
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    /// Decodes one symbol of `tree`.
    #[inline]
    pub(crate) fn decode(&self, tree: Tree, br: &mut Bits<'_>) -> Result<u32, BrotliError> {
        let (peek, _) = br.peek15();
        let base = tree.start as usize;
        let mask = (1u32 << tree.root) - 1;
        let e = *self
            .entries
            .get(base + (peek & mask) as usize)
            .ok_or(BrotliError::BadHuffmanCode)?;
        if e & LINK == 0 {
            br.consume((e >> 16) & 0xFF)?;
            return Ok(e & 0xFFFF);
        }
        let sub = (e >> 16) & 0xFF;
        let off = (e & 0xFFFF) as usize;
        let idx = ((peek >> tree.root) & ((1u32 << sub) - 1)) as usize;
        let e2 = *self
            .entries
            .get(base + off + idx)
            .ok_or(BrotliError::BadHuffmanCode)?;
        if e2 & LINK != 0 {
            return Err(BrotliError::BadHuffmanCode);
        }
        br.consume((e2 >> 16) & 0xFF)?;
        Ok(e2 & 0xFFFF)
    }

    /// Builds the table of a complete canonical code from `lengths` (0 = unused symbol). A code
    /// with a single used symbol decodes it with zero bits.
    pub(crate) fn build(&mut self, lengths: &[u8]) -> Result<Tree, BrotliError> {
        let start = self.entries.len();
        let start32 = u32::try_from(start).map_err(|_| BrotliError::BadHuffmanCode)?;
        let mut count = [0u32; MAX_LEN + 1];
        let mut used = 0usize;
        let mut only = 0u32;
        for (sym, &l) in lengths.iter().enumerate() {
            if l as usize > MAX_LEN {
                return Err(BrotliError::BadHuffmanCode);
            }
            if l > 0 {
                count[l as usize] += 1;
                used += 1;
                only = sym as u32;
            }
        }
        if used == 0 {
            return Err(BrotliError::BadHuffmanCode);
        }
        if used == 1 {
            self.entries.push(only);
            return Ok(Tree {
                start: start32,
                root: 0,
            });
        }
        let max_len = (1..=MAX_LEN).rev().find(|&l| count[l] > 0).unwrap_or(1) as u32;
        let root = max_len.min(ROOT_BITS);
        // First canonical code of each length.
        let mut next = [0u32; MAX_LEN + 2];
        let mut code = 0u32;
        for l in 1..=MAX_LEN {
            code = (code + count[l - 1]) << 1;
            next[l] = code;
        }
        // Codes as (reversed code, length, symbol), in symbol order.
        let mut codes: Vec<(u32, u32, u32)> = Vec::with_capacity(used);
        for (sym, &l) in lengths.iter().enumerate() {
            if l == 0 {
                continue;
            }
            let l = u32::from(l);
            let c = next[l as usize];
            next[l as usize] += 1;
            if c >= (1 << l) {
                return Err(BrotliError::BadHuffmanCode); // over-subscribed
            }
            codes.push((reverse(c, l), l, sym as u32));
        }
        // Second-level table size of each root slot: the longest code through it.
        let root_size = 1usize << root;
        let mut sub_len = vec![0u32; root_size];
        for &(rev, l, _) in &codes {
            if l > root {
                let slot = (rev & ((1 << root) - 1)) as usize;
                if let Some(s) = sub_len.get_mut(slot) {
                    *s = (*s).max(l - root);
                }
            }
        }
        self.entries.resize(start + root_size, 0);
        let mut sub_off = vec![0u32; root_size];
        let mut total = root_size;
        for slot in 0..root_size {
            let bits = sub_len[slot];
            if bits > 0 {
                let off = u32::try_from(total).ok().filter(|&o| o <= 0xFFFF);
                let off = off.ok_or(BrotliError::BadHuffmanCode)?;
                sub_off[slot] = off;
                self.entries[start + slot] = LINK | (bits << 16) | off;
                total += 1 << bits;
            }
        }
        self.entries.resize(start + total, 0);
        for &(rev, l, sym) in &codes {
            let entry = (l << 16) | sym;
            if l <= root {
                let mut i = rev as usize;
                while i < root_size {
                    self.entries[start + i] = entry;
                    i += 1 << l;
                }
            } else {
                let slot = (rev & ((1 << root) - 1)) as usize;
                let bits = sub_len[slot];
                let base = start + sub_off[slot] as usize;
                let mut i = (rev >> root) as usize;
                while i < (1 << bits) {
                    self.entries[base + i] = entry;
                    i += 1 << (l - root);
                }
            }
        }
        Ok(Tree {
            start: start32,
            root,
        })
    }

    /// Reads a prefix code description (§3.4 simple or §3.5 complex) for an alphabet of
    /// `alphabet` symbols and builds its table.
    pub(crate) fn read_code(
        &mut self,
        br: &mut Bits<'_>,
        alphabet: u32,
    ) -> Result<Tree, BrotliError> {
        let mut lengths = vec![0u8; alphabet as usize];
        let hskip = br.read(2)?;
        if hskip == 1 {
            read_simple(br, alphabet, &mut lengths)?;
        } else {
            read_complex(br, hskip, &mut lengths)?;
        }
        self.build(&lengths)
    }
}

fn reverse(code: u32, len: u32) -> u32 {
    code.reverse_bits() >> (32 - len)
}

/// Bits needed for a symbol of an alphabet of `n` symbols (`n >= 2`).
fn alphabet_bits(n: u32) -> u32 {
    32 - (n.max(2) - 1).leading_zeros()
}

/// §3.4 simple prefix code.
fn read_simple(br: &mut Bits<'_>, alphabet: u32, lengths: &mut [u8]) -> Result<(), BrotliError> {
    let nsym = br.read(2)? as usize + 1;
    let bits = alphabet_bits(alphabet);
    let mut syms = [0usize; 4];
    for sym in syms.iter_mut().take(nsym) {
        let s = br.read(bits)?;
        if s >= alphabet {
            return Err(BrotliError::BadHuffmanCode);
        }
        *sym = s as usize;
    }
    for i in 0..nsym {
        for j in i + 1..nsym {
            if syms[i] == syms[j] {
                return Err(BrotliError::BadHuffmanCode);
            }
        }
    }
    let lens: &[u8] = match nsym {
        1 => &[1],
        2 => &[1, 1],
        3 => &[1, 2, 2],
        _ => {
            if br.read(1)? == 0 {
                &[2, 2, 2, 2]
            } else {
                &[1, 2, 3, 3]
            }
        }
    };
    for (i, &l) in lens.iter().enumerate() {
        lengths[syms[i]] = l;
    }
    Ok(())
}

/// Order of the code length code lengths (§3.5).
const CLEN_ORDER: [usize; 18] = [1, 2, 3, 4, 0, 5, 17, 6, 16, 7, 8, 9, 10, 11, 12, 13, 14, 15];
/// The fixed code of a code length code length, indexed by the next 4 bits: (bits, value).
const CLEN_PREFIX_LEN: [u8; 16] = [2, 2, 2, 3, 2, 2, 2, 4, 2, 2, 2, 3, 2, 2, 2, 4];
const CLEN_PREFIX_VAL: [u8; 16] = [0, 4, 3, 2, 0, 4, 3, 1, 0, 4, 3, 2, 0, 4, 3, 5];

/// §3.5 complex prefix code.
fn read_complex(br: &mut Bits<'_>, hskip: u32, lengths: &mut [u8]) -> Result<(), BrotliError> {
    let mut clen = [0u8; 18];
    let mut space: i32 = 32;
    let mut num_codes = 0;
    for &sym in CLEN_ORDER.iter().skip(hskip as usize) {
        let (peek, avail) = br.peek15();
        let idx = (peek & 0xF) as usize;
        let need = u32::from(CLEN_PREFIX_LEN[idx]);
        if need > avail {
            return Err(BrotliError::UnexpectedEof);
        }
        br.consume(need)?;
        let v = CLEN_PREFIX_VAL[idx];
        clen[sym] = v;
        if v != 0 {
            space -= 32 >> v;
            num_codes += 1;
            if space <= 0 {
                break;
            }
        }
    }
    if !(num_codes == 1 || space == 0) {
        return Err(BrotliError::BadHuffmanCode);
    }
    let mut t = Tables::default();
    let tree = t.build(&clen)?;
    let alphabet = lengths.len();
    let mut symbol = 0usize;
    let mut prev_len: u8 = 8;
    let mut repeat: usize = 0;
    let mut repeat_len: u8 = 0;
    let mut space: i32 = 1 << 15;
    while symbol < alphabet && space > 0 {
        let s = t.decode(tree, br)?;
        if s < 16 {
            repeat = 0;
            lengths[symbol] = s as u8;
            if s != 0 {
                prev_len = s as u8;
                space -= (1 << 15) >> s;
            }
            symbol += 1;
        } else {
            let extra = if s == 16 { 2 } else { 3 };
            let new_len = if s == 16 { prev_len } else { 0 };
            let r = br.read(extra)? as usize;
            if repeat_len != new_len {
                repeat = 0;
                repeat_len = new_len;
            }
            let old = repeat;
            if repeat > 0 {
                repeat = (repeat - 2) << extra;
            }
            repeat += r + 3;
            let delta = repeat - old;
            if symbol + delta > alphabet {
                return Err(BrotliError::BadHuffmanCode);
            }
            for l in &mut lengths[symbol..symbol + delta] {
                *l = repeat_len;
            }
            symbol += delta;
            if repeat_len != 0 {
                space -= (delta as i32) * ((1 << 15) >> repeat_len);
            }
        }
    }
    if space != 0 {
        return Err(BrotliError::BadHuffmanCode);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_and_decodes_canonical_codes() {
        // Lengths 1,2,3,3 for symbols 0..4: codes 0, 10, 110, 111 (sent LSB first).
        let mut t = Tables::default();
        let tree = t.build(&[1, 2, 3, 3]).expect("valid");
        // bit stream: sym1 (bits 1,0) sym3 (1,1,1) sym0 (0) sym2 (1,1,0)
        let bits: [u8; 9] = [1, 0, 1, 1, 1, 0, 1, 1, 0];
        let mut byte = [0u8; 2];
        for (i, b) in bits.iter().enumerate() {
            byte[i / 8] |= b << (i % 8);
        }
        let mut br = Bits::new(&byte);
        let got: Vec<u32> = (0..4)
            .map(|_| t.decode(tree, &mut br).expect("sym"))
            .collect();
        assert_eq!(got, [1, 3, 0, 2]);
    }

    #[test]
    fn long_codes_use_second_level_tables() {
        // 12 symbols: lengths 1..=11 plus a second 11 (complete code reaching past 8 bits).
        let lens: Vec<u8> = (1..=11).chain([11]).collect();
        let mut t = Tables::default();
        let tree = t.build(&lens).expect("valid");
        // Symbol 11 has code 11111111111 (eleven ones).
        let data = [0xFF, 0x07];
        let mut br = Bits::new(&data);
        assert_eq!(t.decode(tree, &mut br).expect("sym"), 11);
    }

    #[test]
    fn over_subscribed_is_rejected() {
        let mut t = Tables::default();
        assert!(t.build(&[1, 1, 1]).is_err());
        assert!(t.build(&[0, 0]).is_err());
    }
}
