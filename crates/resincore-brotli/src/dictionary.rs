//! The static dictionary and word transforms (RFC 7932 §8, Appendix A and B).
//!
//! `data/dictionary.bin` is the 122,784-byte dictionary of Appendix A, vendored unmodified from
//! google/brotli (see `data/SOURCE.md`); it is compiled into the binary.

use crate::tables::TRANSFORMS;

/// The dictionary words, grouped by length (4..=24 bytes).
pub(crate) static DICTIONARY: &[u8; 122_784] = include_bytes!("../data/dictionary.bin");

/// `NDBITS`: log2 of the number of words of each length (0 for lengths without words).
pub(crate) const NDBITS: [u32; 25] = [
    0, 0, 0, 0, 10, 10, 11, 11, 10, 10, 10, 10, 10, 9, 9, 8, 7, 7, 8, 7, 7, 6, 6, 5, 5,
];

/// Shortest and longest dictionary word.
pub(crate) const MIN_WORD: usize = 4;
pub(crate) const MAX_WORD: usize = 24;

/// `DOFFSET`: where the words of each length start.
pub(crate) const OFFSETS: [usize; 25] = offsets();

const fn offsets() -> [usize; 25] {
    let mut out = [0usize; 25];
    let mut l = MIN_WORD;
    while l < MAX_WORD {
        out[l + 1] = out[l] + (l << NDBITS[l]);
        l += 1;
    }
    out
}

/// Number of transforms.
pub(crate) const NUM_TRANSFORMS: usize = TRANSFORMS.len();

const OMIT_LAST_9: u8 = 9;
const UPPERCASE_FIRST: u8 = 10;
const UPPERCASE_ALL: u8 = 11;
const OMIT_FIRST_1: u8 = 12;
const OMIT_FIRST_9: u8 = 20;

/// Length of word `word` of length `len` after transform `t` (both in range).
pub(crate) fn transformed_len(len: usize, t: usize) -> usize {
    let Some(&(prefix, kind, suffix)) = TRANSFORMS.get(t) else {
        return 0;
    };
    let body = match kind {
        1..=OMIT_LAST_9 => len.saturating_sub(usize::from(kind)),
        OMIT_FIRST_1..=OMIT_FIRST_9 => len.saturating_sub(usize::from(kind - OMIT_FIRST_1 + 1)),
        _ => len,
    };
    prefix.len() + body + suffix.len()
}

/// Appends word `word` (bytes from the dictionary) with transform `t` applied to `out`.
pub(crate) fn push_transformed(out: &mut Vec<u8>, word: &[u8], t: usize) {
    let Some(&(prefix, kind, suffix)) = TRANSFORMS.get(t) else {
        return;
    };
    out.extend_from_slice(prefix);
    let body: &[u8] = match kind {
        1..=OMIT_LAST_9 => word
            .get(..word.len().saturating_sub(usize::from(kind)))
            .unwrap_or(&[]),
        OMIT_FIRST_1..=OMIT_FIRST_9 => word
            .get(usize::from(kind - OMIT_FIRST_1 + 1)..)
            .unwrap_or(&[]),
        _ => word,
    };
    let start = out.len();
    out.extend_from_slice(body);
    match kind {
        UPPERCASE_FIRST => {
            to_upper(&mut out[start..]);
        }
        UPPERCASE_ALL => {
            let mut i = start;
            while i < out.len() {
                i += to_upper(&mut out[i..]);
            }
        }
        _ => {}
    }
    out.extend_from_slice(suffix);
}

/// The RFC's simplified uppercasing of the UTF-8 sequence at the start of `p`; returns the
/// number of bytes stepped over. Changes that would fall past the end of `p` are dropped (the
/// reference decoder makes them in bytes the suffix overwrites).
fn to_upper(p: &mut [u8]) -> usize {
    let Some(&b) = p.first() else {
        return 1;
    };
    if b < 0xC0 {
        if b.is_ascii_lowercase() {
            p[0] ^= 32;
        }
        return 1;
    }
    if b < 0xE0 {
        if let Some(x) = p.get_mut(1) {
            *x ^= 32;
        }
        return 2;
    }
    if let Some(x) = p.get_mut(2) {
        *x ^= 5;
    }
    3
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_cover_the_dictionary() {
        assert_eq!(OFFSETS[4], 0);
        assert_eq!(OFFSETS[24] + (24 << NDBITS[24]), DICTIONARY.len());
        assert_eq!(NUM_TRANSFORMS, 121);
    }

    #[test]
    fn transforms() {
        // Word 0 of length 4 is "time".
        let w = &DICTIONARY[..4];
        assert_eq!(w, b"time");
        let mut out = Vec::new();
        push_transformed(&mut out, w, 0);
        assert_eq!(out, b"time");
        out.clear();
        push_transformed(&mut out, w, 9); // UppercaseFirst
        assert_eq!(out, b"Time");
        out.clear();
        push_transformed(&mut out, w, 44); // UppercaseAll
        assert_eq!(out, b"TIME");
        out.clear();
        push_transformed(&mut out, w, 3); // OmitFirst1
        assert_eq!(out, b"ime");
        for t in 0..NUM_TRANSFORMS {
            out.clear();
            push_transformed(&mut out, w, t);
            assert_eq!(out.len(), transformed_len(4, t), "transform {t}");
        }
    }
}
