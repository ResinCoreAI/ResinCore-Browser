//! Brotli (RFC 7932) decoder for the ResinCore browser.
//!
//! Decision record: `docs/decisions/0027-brotli-in-house.md`. Used for `Content-Encoding: br`
//! (`resincore-net`) and WOFF2 fonts (`resincore-text`).
//!
//! - The whole RFC: uncompressed, metadata and compressed meta-blocks, block switching, context
//!   modelling (all four literal context modes, distance contexts, inverse move-to-front), the
//!   static dictionary with all 121 transforms, and window sizes 10..=24 bits. The "large
//!   window" extension and shared dictionaries are not part of RFC 7932 and are rejected.
//! - Strict like the reference decoder: invalid or incomplete prefix codes, non-zero padding
//!   bits, over-long nibble counts, distances outside the window and dictionary, and meta-block
//!   length overruns are errors.
//! - **One-shot** over input that is already in memory (HTTP bodies and font tables are):
//!   back-references read the output buffer, so the only window is the output itself.
//! - **Bounded:** output never grows past the caller's `max_output` (checked before each write,
//!   never sized from a length in the stream); prefix-code tables are rebuilt in one arena per
//!   meta-block whose size is bounded by the alphabet sizes (at most 256 + 256 + 256 trees of at
//!   most 1,080 entries, about 3.3 MB in the worst case, typically a few KiB); no recursion.
//!
//! ```
//! // "hello" as a single uncompressed meta-block: WBITS=16, ISLAST=0, MLEN=5,
//! // ISUNCOMPRESSED=1, the bytes, then an empty last meta-block.
//! let stream = [0x40, 0x00, 0x10, 0x68, 0x65, 0x6c, 0x6c, 0x6f, 0x03];
//! let out = resincore_brotli::decompress(&stream, 1 << 20).unwrap();
//! assert_eq!(out, b"hello");
//! ```

mod bits;
mod dictionary;
mod huffman;
mod tables;

use core::fmt;

use bits::Bits;
use dictionary::{DICTIONARY, MAX_WORD, MIN_WORD, NDBITS, NUM_TRANSFORMS, OFFSETS};
use huffman::{Tables, Tree};
use tables::CONTEXT_LOOKUP;

/// A malformed or truncated stream, or the output limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrotliError {
    /// Invalid window size in the stream header (including the large-window marker).
    BadHeader,
    /// Invalid meta-block header: over-long nibble or byte count, reserved bit set.
    BadMetaBlockHeader,
    /// Non-zero padding bits before uncompressed or metadata bytes, or after the last
    /// meta-block.
    BadPadding,
    /// Invalid prefix code: duplicate or out-of-range symbols, over-subscribed or incomplete
    /// code, bad repeat code.
    BadHuffmanCode,
    /// Context map run past the end of the map.
    BadContextMap,
    /// Literals or copies past the meta-block length.
    BadBlockLength,
    /// A distance past the window and the dictionary, or a dictionary reference with a word
    /// length or transform that does not exist.
    BadDistance,
    /// The input ended before the last meta-block was complete.
    UnexpectedEof,
    /// The output would be larger than the caller's limit.
    OutputLimit,
}

impl fmt::Display for BrotliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::BadHeader => "invalid brotli stream header",
            Self::BadMetaBlockHeader => "invalid brotli meta-block header",
            Self::BadPadding => "non-zero brotli padding bits",
            Self::BadHuffmanCode => "invalid brotli prefix code",
            Self::BadContextMap => "invalid brotli context map",
            Self::BadBlockLength => "brotli data past the meta-block length",
            Self::BadDistance => "invalid brotli distance",
            Self::UnexpectedEof => "unexpected end of brotli stream",
            Self::OutputLimit => "brotli output larger than the limit",
        })
    }
}

impl std::error::Error for BrotliError {}

/// Decodes a complete brotli stream. Bytes after the end of the stream are ignored (see
/// [`decompress_into`] for how many were used). Fails with [`BrotliError::OutputLimit`] as soon
/// as the output would pass `max_output` bytes.
pub fn decompress(input: &[u8], max_output: usize) -> Result<Vec<u8>, BrotliError> {
    let mut out = Vec::new();
    decompress_into(input, &mut out, max_output)?;
    Ok(out)
}

/// Like [`decompress`], appending to `out` (whose existing bytes are not part of the window and
/// do not count against `max_output`). Returns the number of input bytes the stream used.
pub fn decompress_into(
    input: &[u8],
    out: &mut Vec<u8>,
    max_output: usize,
) -> Result<usize, BrotliError> {
    let base = out.len();
    let mut d = Decoder {
        br: Bits::new(input),
        out,
        base,
        limit: base.saturating_add(max_output),
        dist_rb: [16, 15, 11, 4],
        dist_rb_idx: 0,
        tables: Tables::default(),
        window: 0,
    };
    d.run()?;
    Ok(d.br.consumed())
}

/// (base, extra bits) of the 24 insert length codes.
const INSERT_CODES: [(u32, u32); 24] = [
    (0, 0),
    (1, 0),
    (2, 0),
    (3, 0),
    (4, 0),
    (5, 0),
    (6, 1),
    (8, 1),
    (10, 2),
    (14, 2),
    (18, 3),
    (26, 3),
    (34, 4),
    (50, 4),
    (66, 5),
    (98, 5),
    (130, 6),
    (194, 7),
    (322, 8),
    (578, 9),
    (1090, 10),
    (2114, 12),
    (6210, 14),
    (22594, 24),
];

/// (base, extra bits) of the 24 copy length codes.
const COPY_CODES: [(u32, u32); 24] = [
    (2, 0),
    (3, 0),
    (4, 0),
    (5, 0),
    (6, 0),
    (7, 0),
    (8, 0),
    (9, 0),
    (10, 1),
    (12, 1),
    (14, 2),
    (18, 2),
    (22, 3),
    (30, 3),
    (38, 4),
    (54, 4),
    (70, 5),
    (102, 5),
    (134, 6),
    (198, 7),
    (326, 8),
    (582, 9),
    (1094, 10),
    (2118, 24),
];

/// (offset, extra bits) of the 26 block count codes.
const BLOCK_COUNT_CODES: [(u32, u32); 26] = [
    (1, 2),
    (5, 2),
    (9, 2),
    (13, 2),
    (17, 3),
    (25, 3),
    (33, 3),
    (41, 3),
    (49, 4),
    (65, 4),
    (81, 4),
    (97, 4),
    (113, 5),
    (145, 5),
    (177, 5),
    (209, 5),
    (241, 6),
    (305, 6),
    (369, 7),
    (497, 8),
    (753, 9),
    (1265, 10),
    (2289, 11),
    (4337, 12),
    (8433, 13),
    (16625, 24),
];

/// (insert code base, copy code base, implicit distance 0) of each 64-symbol cell of the
/// insert-and-copy alphabet (§5).
const CMD_CELLS: [(u32, u32, bool); 11] = [
    (0, 0, true),
    (0, 8, true),
    (0, 0, false),
    (0, 8, false),
    (8, 0, false),
    (8, 8, false),
    (0, 16, false),
    (16, 0, false),
    (8, 16, false),
    (16, 8, false),
    (16, 16, false),
];

/// Block switching state of one category (literals, commands, distances).
#[derive(Default)]
struct Blocks {
    n_types: u32,
    types: Tree,
    counts: Tree,
    cur: u32,
    prev: u32,
    left: u32,
}

struct Decoder<'a, 'o> {
    br: Bits<'a>,
    out: &'o mut Vec<u8>,
    /// Length of `out` before this stream.
    base: usize,
    /// `out.len()` may not pass this.
    limit: usize,
    dist_rb: [u32; 4],
    dist_rb_idx: usize,
    tables: Tables,
    /// Largest backward distance (`(1 << WBITS) - 16`).
    window: usize,
}

impl Decoder<'_, '_> {
    fn run(&mut self) -> Result<(), BrotliError> {
        let wbits = self.window_bits()?;
        self.window = (1usize << wbits) - 16;
        loop {
            let last = self.br.read(1)? == 1;
            if last && self.br.read(1)? == 1 {
                break; // ISLASTEMPTY
            }
            let nibbles = match self.br.read(2)? {
                3 => 0,
                n => n + 4,
            };
            if nibbles == 0 {
                self.metadata()?;
                if last {
                    break;
                }
                continue;
            }
            let mut mlen: usize = 0;
            for i in 0..nibbles {
                let v = self.br.read(4)? as usize;
                if i + 1 == nibbles && nibbles > 4 && v == 0 {
                    return Err(BrotliError::BadMetaBlockHeader);
                }
                mlen |= v << (4 * i);
            }
            let mlen = mlen + 1;
            if !last && self.br.read(1)? == 1 {
                // ISUNCOMPRESSED
                self.br.align()?;
                self.reserve(mlen)?;
                self.br.copy_bytes(mlen, self.out)?;
                continue;
            }
            self.compressed(mlen)?;
            if last {
                break;
            }
        }
        self.br.align()
    }

    /// §9.1 WBITS.
    fn window_bits(&mut self) -> Result<u32, BrotliError> {
        if self.br.read(1)? == 0 {
            return Ok(16);
        }
        let n = self.br.read(3)?;
        if n != 0 {
            return Ok(17 + n);
        }
        match self.br.read(3)? {
            0 => Ok(17),
            1 => Err(BrotliError::BadHeader), // large-window marker
            m => Ok(8 + m),
        }
    }

    /// A metadata meta-block (MNIBBLES = 0): skipped.
    fn metadata(&mut self) -> Result<(), BrotliError> {
        if self.br.read(1)? != 0 {
            return Err(BrotliError::BadMetaBlockHeader);
        }
        let nbytes = self.br.read(2)?;
        let mut len: usize = 0;
        for i in 0..nbytes {
            let v = self.br.read(8)? as usize;
            if i + 1 == nbytes && nbytes > 1 && v == 0 {
                return Err(BrotliError::BadMetaBlockHeader);
            }
            len |= v << (8 * i);
        }
        if nbytes > 0 {
            len += 1;
        }
        self.br.align()?;
        self.br.skip_bytes(len)
    }

    /// Fails unless `n` more output bytes fit the limit.
    #[inline]
    fn reserve(&self, n: usize) -> Result<(), BrotliError> {
        if n > self.limit.saturating_sub(self.out.len()) {
            Err(BrotliError::OutputLimit)
        } else {
            Ok(())
        }
    }

    /// §9.2 var-length number 1..=256.
    fn read_count256(&mut self) -> Result<u32, BrotliError> {
        if self.br.read(1)? == 0 {
            return Ok(1);
        }
        let n = self.br.read(3)?;
        Ok((1 << n) + self.br.read(n)? + 1)
    }

    fn read_block_count(&mut self, tree: Tree) -> Result<u32, BrotliError> {
        let sym = self.tables.decode(tree, &mut self.br)? as usize;
        let &(base, bits) = BLOCK_COUNT_CODES
            .get(sym)
            .ok_or(BrotliError::BadHuffmanCode)?;
        Ok(base + self.br.read(bits)?)
    }

    fn read_blocks(&mut self) -> Result<Blocks, BrotliError> {
        let n_types = self.read_count256()?;
        let mut b = Blocks {
            n_types,
            cur: 0,
            prev: 1,
            left: u32::MAX,
            ..Blocks::default()
        };
        if n_types >= 2 {
            b.types = self.tables.read_code(&mut self.br, n_types + 2)?;
            b.counts = self.tables.read_code(&mut self.br, 26)?;
            b.left = self.read_block_count(b.counts)?;
        }
        Ok(b)
    }

    /// Starts the next block of `b` (its count reached zero).
    fn switch(&mut self, b: &mut Blocks) -> Result<(), BrotliError> {
        let sym = self.tables.decode(b.types, &mut self.br)?;
        let next = match sym {
            0 => b.prev,
            1 => (b.cur + 1) % b.n_types,
            s => s - 2,
        };
        if next >= b.n_types {
            return Err(BrotliError::BadHuffmanCode);
        }
        b.prev = b.cur;
        b.cur = next;
        b.left = self.read_block_count(b.counts)?;
        Ok(())
    }

    /// §7.3 context map of `size` entries for `ntrees` trees.
    fn read_context_map(&mut self, size: usize, ntrees: u32) -> Result<Vec<u8>, BrotliError> {
        let mut map = vec![0u8; size];
        if ntrees < 2 {
            return Ok(map);
        }
        let rlemax = if self.br.read(1)? == 1 {
            self.br.read(4)? + 1
        } else {
            0
        };
        let mut t = Tables::default();
        let tree = t.read_code(&mut self.br, ntrees + rlemax)?;
        let mut i = 0;
        while i < size {
            let s = t.decode(tree, &mut self.br)?;
            if s == 0 {
                i += 1;
            } else if s <= rlemax {
                let run = ((1u32 << s) + self.br.read(s)?) as usize;
                if run > size - i {
                    return Err(BrotliError::BadContextMap);
                }
                i += run; // zeros already there
            } else {
                map[i] = (s - rlemax) as u8;
                i += 1;
            }
        }
        if self.br.read(1)? == 1 {
            inverse_mtf(&mut map);
        }
        Ok(map)
    }

    fn compressed(&mut self, mlen: usize) -> Result<(), BrotliError> {
        self.tables.clear();
        let mut lit = self.read_blocks()?;
        let mut cmd = self.read_blocks()?;
        let mut dst = self.read_blocks()?;
        let npostfix = self.br.read(2)?;
        let ndirect = self.br.read(4)? << npostfix;
        let mut modes = Vec::with_capacity(lit.n_types as usize);
        for _ in 0..lit.n_types {
            modes.push(self.br.read(2)? as usize);
        }
        let ntrees_l = self.read_count256()?;
        let cmap_l = self.read_context_map(64 * lit.n_types as usize, ntrees_l)?;
        let ntrees_d = self.read_count256()?;
        let cmap_d = self.read_context_map(4 * dst.n_types as usize, ntrees_d)?;
        let mut lit_trees = Vec::with_capacity(ntrees_l as usize);
        for _ in 0..ntrees_l {
            lit_trees.push(self.tables.read_code(&mut self.br, 256)?);
        }
        let mut cmd_trees = Vec::with_capacity(cmd.n_types as usize);
        for _ in 0..cmd.n_types {
            cmd_trees.push(self.tables.read_code(&mut self.br, 704)?);
        }
        let dist_alphabet = 16 + ndirect + (48 << npostfix);
        let mut dist_trees = Vec::with_capacity(ntrees_d as usize);
        for _ in 0..ntrees_d {
            dist_trees.push(self.tables.read_code(&mut self.br, dist_alphabet)?);
        }
        let postfix_mask = (1u32 << npostfix) - 1;

        let mut left = mlen;
        while left > 0 {
            // Insert-and-copy command.
            if cmd.left == 0 {
                self.switch(&mut cmd)?;
            }
            cmd.left = cmd.left.wrapping_sub(1);
            let tree = *cmd_trees
                .get(cmd.cur as usize)
                .ok_or(BrotliError::BadHuffmanCode)?;
            let sym = self.tables.decode(tree, &mut self.br)?;
            let &(ibase, cbase, implicit) = CMD_CELLS
                .get((sym >> 6) as usize)
                .ok_or(BrotliError::BadHuffmanCode)?;
            let (ib, ie) = INSERT_CODES[(ibase + ((sym >> 3) & 7)) as usize];
            let (cb, ce) = COPY_CODES[(cbase + (sym & 7)) as usize];
            let insert = (ib + self.br.read(ie)?) as usize;
            let copy = (cb + self.br.read(ce)?) as usize;

            // Literals.
            if insert > left {
                return Err(BrotliError::BadBlockLength);
            }
            self.reserve(insert)?;
            for _ in 0..insert {
                if lit.left == 0 {
                    self.switch(&mut lit)?;
                }
                lit.left = lit.left.wrapping_sub(1);
                let n = self.out.len() - self.base;
                let p1 = if n >= 1 {
                    self.out[self.out.len() - 1]
                } else {
                    0
                };
                let p2 = if n >= 2 {
                    self.out[self.out.len() - 2]
                } else {
                    0
                };
                let mode = modes.get(lit.cur as usize).copied().unwrap_or(0);
                let ctx = CONTEXT_LOOKUP[mode * 512 + usize::from(p1)]
                    | CONTEXT_LOOKUP[mode * 512 + 256 + usize::from(p2)];
                let t = cmap_l
                    .get(lit.cur as usize * 64 + usize::from(ctx))
                    .copied()
                    .unwrap_or(0);
                let tree = *lit_trees
                    .get(usize::from(t))
                    .ok_or(BrotliError::BadContextMap)?;
                let b = self.tables.decode(tree, &mut self.br)?;
                self.out.push(b as u8);
            }
            left -= insert;
            if left == 0 {
                break; // the copy part of the last command is not used
            }

            // Distance.
            let distance: u64;
            let mut push = false;
            if implicit {
                distance = u64::from(self.last_distance(0));
            } else {
                if dst.left == 0 {
                    self.switch(&mut dst)?;
                }
                dst.left = dst.left.wrapping_sub(1);
                let dctx = if copy > 4 { 3 } else { copy - 2 };
                let t = cmap_d
                    .get(dst.cur as usize * 4 + dctx)
                    .copied()
                    .unwrap_or(0);
                let tree = *dist_trees
                    .get(usize::from(t))
                    .ok_or(BrotliError::BadContextMap)?;
                let code = self.tables.decode(tree, &mut self.br)?;
                if code < 16 {
                    distance = self.short_distance(code)?;
                    push = code != 0;
                } else if code < 16 + ndirect {
                    distance = u64::from(code - 15);
                    push = true;
                } else {
                    let d = code - ndirect - 16;
                    let nbits = 1 + (d >> (npostfix + 1));
                    let hcode = d >> npostfix;
                    let lcode = d & postfix_mask;
                    let offset = ((2 + u64::from(hcode & 1)) << nbits) - 4;
                    let extra = u64::from(self.br.read(nbits)?);
                    distance = ((offset + extra) << npostfix) + u64::from(lcode + ndirect) + 1;
                    push = true;
                }
            }

            // Copy or dictionary word.
            let pos = self.out.len() - self.base;
            let max_distance = pos.min(self.window) as u64;
            if distance <= max_distance {
                if copy > left {
                    return Err(BrotliError::BadBlockLength);
                }
                self.reserve(copy)?;
                let dist = distance as usize;
                let from = self.out.len() - dist;
                if dist >= copy {
                    self.out.extend_from_within(from..from + copy);
                } else {
                    for i in 0..copy {
                        let b = self.out[from + i];
                        self.out.push(b);
                    }
                }
                if push {
                    self.dist_rb[self.dist_rb_idx & 3] = distance as u32;
                    self.dist_rb_idx = self.dist_rb_idx.wrapping_add(1);
                }
                left -= copy;
            } else {
                let n = self.dictionary_word(distance - max_distance - 1, copy, left)?;
                left -= n;
            }
        }
        Ok(())
    }

    /// The `i`-th last distance (0 = last).
    fn last_distance(&self, i: usize) -> u32 {
        self.dist_rb[self.dist_rb_idx.wrapping_sub(1 + i) & 3]
    }

    /// §4 distance codes 0..=15.
    fn short_distance(&self, code: u32) -> Result<u64, BrotliError> {
        let (which, delta): (usize, i64) = match code {
            0..=3 => (code as usize, 0),
            4 => (0, -1),
            5 => (0, 1),
            6 => (0, -2),
            7 => (0, 2),
            8 => (0, -3),
            9 => (0, 3),
            10 => (1, -1),
            11 => (1, 1),
            12 => (1, -2),
            13 => (1, 2),
            14 => (1, -3),
            _ => (1, 3),
        };
        let d = i64::from(self.last_distance(which)) + delta;
        if d <= 0 {
            return Err(BrotliError::BadDistance);
        }
        Ok(d as u64)
    }

    /// §8 static dictionary reference; returns the bytes written.
    fn dictionary_word(
        &mut self,
        address: u64,
        len: usize,
        left: usize,
    ) -> Result<usize, BrotliError> {
        if !(MIN_WORD..=MAX_WORD).contains(&len) {
            return Err(BrotliError::BadDistance);
        }
        let shift = NDBITS[len];
        let word_idx = (address & ((1u64 << shift) - 1)) as usize;
        let transform = address >> shift;
        if transform >= NUM_TRANSFORMS as u64 {
            return Err(BrotliError::BadDistance);
        }
        let transform = transform as usize;
        let start = OFFSETS[len] + word_idx * len;
        let word = DICTIONARY
            .get(start..start + len)
            .ok_or(BrotliError::BadDistance)?;
        let n = dictionary::transformed_len(len, transform);
        if n > left {
            return Err(BrotliError::BadBlockLength);
        }
        self.reserve(n)?;
        dictionary::push_transformed(self.out, word, transform);
        Ok(n)
    }
}

/// §7.3 inverse move-to-front transform.
fn inverse_mtf(map: &mut [u8]) {
    let mut mtf: [u8; 256] = core::array::from_fn(|i| i as u8);
    for v in map.iter_mut() {
        let idx = usize::from(*v);
        let value = mtf[idx];
        *v = value;
        mtf.copy_within(0..idx, 1);
        mtf[0] = value;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_streams() {
        // WBITS=16 + ISLAST + ISLASTEMPTY: bits 0,1,1 -> 0x06.
        assert_eq!(decompress(&[0x06], 10), Ok(Vec::new()));
        assert_eq!(decompress(&[], 10), Err(BrotliError::UnexpectedEof));
        // Non-zero padding after the last meta-block.
        assert_eq!(decompress(&[0x0E], 10), Err(BrotliError::BadPadding));
    }

    #[test]
    fn output_limit() {
        let stream = [0x40, 0x00, 0x10, 0x68, 0x65, 0x6c, 0x6c, 0x6f, 0x03];
        assert_eq!(decompress(&stream, 5).as_deref(), Ok(&b"hello"[..]));
        assert_eq!(decompress(&stream, 4), Err(BrotliError::OutputLimit));
    }

    #[test]
    fn mtf() {
        let mut m = [1, 1, 0, 2];
        inverse_mtf(&mut m);
        assert_eq!(m, [1, 0, 0, 2]);
    }
}
