//! Streaming decoders (Encoding Standard §8–§10, §14.5, §14.6).

use crate::{Encoding, Kind};

/// Remove a leading U+FEFF (set only for UTF-8 and UTF-16 decoders with BOM removal).
const STRIP_BOM: u8 = 1 << 0;
/// The replacement decoder has already emitted its single U+FFFD.
const REPLACED: u8 = 1 << 1;
/// UTF-16: `buf[0..2]` holds a lead surrogate (little-endian).
const HAVE_SURROGATE: u8 = 1 << 2;
/// UTF-16: `buf[2]` holds the first byte of a code unit.
const HAVE_LEAD_BYTE: u8 = 1 << 3;

/// A streaming decoder created by [`Encoding::new_decoder`] or
/// [`Encoding::new_decoder_with_bom_removal`].
///
/// Feeding the input in any split gives the same output as feeding it whole. The whole
/// decoder is 16 bytes: the encoding pointer plus at most three pending input bytes and flags.
#[derive(Clone, Debug)]
pub struct Decoder {
    encoding: &'static Encoding,
    /// UTF-8: the bytes of an incomplete sequence (`len` of them). UTF-16: see the flags.
    buf: [u8; 3],
    len: u8,
    flags: u8,
}

/// Total length and allowed range of the second byte for a UTF-8 lead byte.
fn utf8_lead(lead: u8) -> Option<(usize, u8, u8)> {
    match lead {
        0xC2..=0xDF => Some((2, 0x80, 0xBF)),
        0xE0 => Some((3, 0xA0, 0xBF)),
        0xED => Some((3, 0x80, 0x9F)),
        0xE1..=0xEF => Some((3, 0x80, 0xBF)),
        0xF0 => Some((4, 0x90, 0xBF)),
        0xF4 => Some((4, 0x80, 0x8F)),
        0xF1..=0xF3 => Some((4, 0x80, 0xBF)),
        _ => None,
    }
}

impl Decoder {
    pub(crate) fn new(encoding: &'static Encoding, bom_removal: bool) -> Self {
        let strips = matches!(encoding.kind, Kind::Utf8 | Kind::Utf16Le | Kind::Utf16Be);
        Decoder {
            encoding,
            buf: [0; 3],
            len: 0,
            flags: if bom_removal && strips { STRIP_BOM } else { 0 },
        }
    }

    /// The encoding this decoder decodes.
    pub fn encoding(&self) -> &'static Encoding {
        self.encoding
    }

    /// Upper bound on the number of bytes the next [`Decoder::decode_to_string`] call appends
    /// to `dst` for `src_len` input bytes, including what `last = true` flushes.
    pub fn max_utf8_len(&self, src_len: usize) -> usize {
        match self.encoding.kind {
            // Each input byte yields at most 3 output bytes (a 4-byte sequence yields 4 bytes
            // from 4 input bytes); an incomplete pending sequence adds at most one U+FFFD.
            Kind::Utf8 => src_len.saturating_mul(3).saturating_add(3),
            // At most 3 pending bytes; every code unit yields at most 3 bytes (a surrogate pair
            // yields 4 from two units); a trailing odd byte adds one U+FFFD.
            Kind::Utf16Le | Kind::Utf16Be => (src_len.saturating_add(3) / 2)
                .saturating_mul(3)
                .saturating_add(3),
            // Every byte maps to one BMP code point (at most 3 UTF-8 bytes).
            Kind::SingleByte(_) | Kind::XUserDefined | Kind::NoDecoder => src_len.saturating_mul(3),
            Kind::Replacement => {
                if self.flags & REPLACED == 0 && src_len > 0 {
                    3
                } else {
                    0
                }
            }
        }
    }

    /// Decode `src` and append the result to `dst`. Malformed input becomes U+FFFD as the
    /// Encoding Standard specifies; returns true if this call replaced anything.
    ///
    /// Pass `last = true` with the final chunk (it may be empty) to flush an incomplete
    /// sequence, which then becomes one U+FFFD.
    pub fn decode_to_string(&mut self, src: &[u8], dst: &mut String, last: bool) -> bool {
        match self.encoding.kind {
            Kind::Utf8 => self.decode_utf8(src, dst, last),
            Kind::Utf16Le => self.decode_utf16(src, dst, last, false),
            Kind::Utf16Be => self.decode_utf16(src, dst, last, true),
            Kind::SingleByte(table) => decode_single_byte(table, src, dst),
            Kind::XUserDefined => {
                dst.reserve(src.len());
                for &b in src {
                    dst.push(if b < 0x80 {
                        char::from(b)
                    } else {
                        char::from_u32(0xF780 + u32::from(b) - 0x80).unwrap_or('\u{FFFD}')
                    });
                }
                false
            }
            Kind::Replacement => {
                if self.flags & REPLACED == 0 && !src.is_empty() {
                    self.flags |= REPLACED;
                    dst.push('\u{FFFD}');
                    true
                } else {
                    false
                }
            }
            Kind::NoDecoder => {
                let mut replaced = false;
                for &b in src {
                    if b < 0x80 {
                        dst.push(char::from(b));
                    } else {
                        dst.push('\u{FFFD}');
                        replaced = true;
                    }
                }
                replaced
            }
        }
    }

    fn emit_str(&mut self, dst: &mut String, s: &str) {
        if s.is_empty() {
            return;
        }
        if self.flags & STRIP_BOM != 0 {
            self.flags &= !STRIP_BOM;
            dst.push_str(s.strip_prefix('\u{FEFF}').unwrap_or(s));
        } else {
            dst.push_str(s);
        }
    }

    fn emit_char(&mut self, dst: &mut String, c: char) {
        if self.flags & STRIP_BOM != 0 {
            self.flags &= !STRIP_BOM;
            if c == '\u{FEFF}' {
                return;
            }
        }
        dst.push(c);
    }

    fn decode_utf8(&mut self, mut src: &[u8], dst: &mut String, last: bool) -> bool {
        let mut replaced = false;

        // Finish a sequence left over from the previous chunk, one byte at a time.
        while self.len > 0 {
            let Some((&b, rest)) = src.split_first() else {
                break;
            };
            let n = usize::from(self.len);
            let Some((needed, lo, hi)) = utf8_lead(self.buf[0]) else {
                // Not reachable: only valid lead bytes are kept.
                self.len = 0;
                self.emit_char(dst, '\u{FFFD}');
                replaced = true;
                break;
            };
            let (lo, hi) = if n == 1 { (lo, hi) } else { (0x80, 0xBF) };
            if !(lo..=hi).contains(&b) {
                // The pending bytes are one maximal subpart; `b` is decoded again below.
                self.len = 0;
                self.emit_char(dst, '\u{FFFD}');
                replaced = true;
                break;
            }
            src = rest;
            if n + 1 == needed {
                let mut seq = [0u8; 4];
                seq[..n].copy_from_slice(&self.buf[..n]);
                seq[n] = b;
                self.len = 0;
                match std::str::from_utf8(&seq[..needed]) {
                    Ok(s) => self.emit_str(dst, s),
                    Err(_) => {
                        self.emit_char(dst, '\u{FFFD}');
                        replaced = true;
                    }
                }
            } else if let Some(slot) = self.buf.get_mut(n) {
                *slot = b;
                self.len += 1;
            }
        }

        if self.len == 0 && !src.is_empty() {
            let total = src.len();
            let mut consumed = 0;
            for chunk in src.utf8_chunks() {
                self.emit_str(dst, chunk.valid());
                let invalid = chunk.invalid();
                consumed += chunk.valid().len() + invalid.len();
                if invalid.is_empty() {
                    continue;
                }
                // An invalid piece at the very end that starts with a valid lead byte and is
                // shorter than its sequence is merely incomplete: keep it for the next chunk.
                let incomplete = consumed == total
                    && utf8_lead(invalid[0]).is_some_and(|(needed, _, _)| invalid.len() < needed);
                if incomplete && !last && invalid.len() <= self.buf.len() {
                    self.buf[..invalid.len()].copy_from_slice(invalid);
                    self.len = invalid.len() as u8;
                } else {
                    self.emit_char(dst, '\u{FFFD}');
                    replaced = true;
                }
            }
        }

        if last && self.len > 0 {
            self.len = 0;
            self.emit_char(dst, '\u{FFFD}');
            replaced = true;
        }
        replaced
    }

    fn decode_utf16(&mut self, src: &[u8], dst: &mut String, last: bool, be: bool) -> bool {
        let mut replaced = false;
        let mut rest = src;
        if self.flags & HAVE_LEAD_BYTE != 0 {
            if let Some((&b, tail)) = rest.split_first() {
                self.flags &= !HAVE_LEAD_BYTE;
                let pair = [self.buf[2], b];
                self.utf16_unit(unit(pair, be), dst, &mut replaced);
                rest = tail;
            }
        }
        let mut pairs = rest.chunks_exact(2);
        for pair in &mut pairs {
            self.utf16_unit(unit([pair[0], pair[1]], be), dst, &mut replaced);
        }
        if let [b] = pairs.remainder() {
            self.buf[2] = *b;
            self.flags |= HAVE_LEAD_BYTE;
        }
        if last && self.flags & (HAVE_LEAD_BYTE | HAVE_SURROGATE) != 0 {
            self.flags &= !(HAVE_LEAD_BYTE | HAVE_SURROGATE);
            self.emit_char(dst, '\u{FFFD}');
            replaced = true;
        }
        replaced
    }

    fn utf16_unit(&mut self, cu: u16, dst: &mut String, replaced: &mut bool) {
        if self.flags & HAVE_SURROGATE != 0 {
            self.flags &= !HAVE_SURROGATE;
            let lead = u16::from_le_bytes([self.buf[0], self.buf[1]]);
            if (0xDC00..=0xDFFF).contains(&cu) {
                let cp = 0x10000 + ((u32::from(lead) - 0xD800) << 10) + (u32::from(cu) - 0xDC00);
                self.emit_char(dst, char::from_u32(cp).unwrap_or('\u{FFFD}'));
                return;
            }
            // Unpaired lead surrogate; `cu` is processed again below.
            self.emit_char(dst, '\u{FFFD}');
            *replaced = true;
        }
        match cu {
            0xD800..=0xDBFF => {
                [self.buf[0], self.buf[1]] = cu.to_le_bytes();
                self.flags |= HAVE_SURROGATE;
            }
            0xDC00..=0xDFFF => {
                self.emit_char(dst, '\u{FFFD}');
                *replaced = true;
            }
            _ => self.emit_char(dst, char::from_u32(u32::from(cu)).unwrap_or('\u{FFFD}')),
        }
    }
}

/// Code unit from two bytes in stream order.
fn unit(pair: [u8; 2], be: bool) -> u16 {
    if be {
        u16::from_be_bytes(pair)
    } else {
        u16::from_le_bytes(pair)
    }
}

/// Single-byte decoder: ASCII runs are copied, other bytes go through the table.
fn decode_single_byte(table: &[u16; 128], src: &[u8], dst: &mut String) -> bool {
    let mut replaced = false;
    dst.reserve(src.len());
    let mut rest = src;
    while !rest.is_empty() {
        let ascii = rest.iter().position(|&b| b >= 0x80).unwrap_or(rest.len());
        let (run, tail) = rest.split_at(ascii);
        if let Ok(s) = std::str::from_utf8(run) {
            dst.push_str(s);
        }
        let high = tail.iter().position(|&b| b < 0x80).unwrap_or(tail.len());
        let (bytes, after) = tail.split_at(high);
        for &b in bytes {
            let cp = table[usize::from(b & 0x7F)];
            match char::from_u32(u32::from(cp)) {
                Some(c) if cp != 0xFFFF => dst.push(c),
                _ => {
                    dst.push('\u{FFFD}');
                    replaced = true;
                }
            }
        }
        rest = after;
    }
    replaced
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{UTF_8, UTF_16BE, UTF_16LE};

    #[test]
    fn decoder_is_small() {
        assert!(std::mem::size_of::<Decoder>() <= 16);
    }

    #[test]
    fn bom_removal() {
        let mut out = String::new();
        let mut d = UTF_8.new_decoder_with_bom_removal();
        d.decode_to_string(b"\xEF", &mut out, false);
        d.decode_to_string(b"\xBB", &mut out, false);
        d.decode_to_string(b"\xBF\xEF\xBB\xBFa", &mut out, true);
        assert_eq!(out, "\u{FEFF}a");

        out.clear();
        let mut d = UTF_16LE.new_decoder_with_bom_removal();
        d.decode_to_string(b"\xFF\xFEa\x00", &mut out, true);
        assert_eq!(out, "a");

        out.clear();
        let mut d = UTF_16BE.new_decoder_with_bom_removal();
        d.decode_to_string(b"\xFF\xFE", &mut out, true);
        assert_eq!(out, "\u{FFFE}");

        out.clear();
        let mut d = UTF_8.new_decoder();
        d.decode_to_string(b"\xEF\xBB\xBF", &mut out, true);
        assert_eq!(out, "\u{FEFF}");
    }
}
