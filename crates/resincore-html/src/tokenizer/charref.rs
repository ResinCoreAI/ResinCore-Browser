//! Character reference helpers: named reference matching by range narrowing (§6.3 of the
//! phase-1 design) and the numeric reference rules of HTML Standard §13.2.5.84.

pub(super) use super::entities_generated::LONGEST_NAME;
use super::entities_generated::{COUNT, ENTITIES, FIRST, NAMES, VALUES};
use super::error::ParseError;

/// The name (without `&`) of table entry `idx`.
fn name(idx: usize) -> &'static [u8] {
    match ENTITIES.get(idx) {
        Some(&(off, _, len, _)) => NAMES
            .as_bytes()
            .get(usize::from(off)..usize::from(off) + usize::from(len))
            .unwrap_or(&[]),
        None => &[],
    }
}

/// The replacement string of table entry `idx`.
pub(super) fn value(idx: u16) -> &'static str {
    match ENTITIES.get(usize::from(idx)) {
        Some(&(_, off, _, len)) => VALUES
            .get(usize::from(off)..usize::from(off) + usize::from(len))
            .unwrap_or(""),
        None => "",
    }
}

/// Length in bytes of the name of entry `idx`.
pub(super) fn name_len(idx: u16) -> usize {
    ENTITIES
        .get(usize::from(idx))
        .map_or(0, |e| usize::from(e.2))
}

/// Whether the name of entry `idx` ends with `;`.
pub(super) fn ends_with_semicolon(idx: u16) -> bool {
    name(usize::from(idx)).last() == Some(&b';')
}

/// The full table range.
pub(super) fn full_range() -> (u16, u16) {
    (0, COUNT as u16)
}

/// Narrow `[lo, hi)` — all names sharing a prefix of `k` bytes — to the names whose byte `k`
/// is `c`. Returns an empty range when no name continues with `c`.
pub(super) fn narrow(lo: u16, hi: u16, k: usize, c: u8) -> (u16, u16) {
    if k == 0 {
        let i = usize::from(c);
        return match (FIRST.get(i), FIRST.get(i + 1)) {
            (Some(&a), Some(&b)) if c < 128 => (a.max(lo), b.min(hi)),
            _ => (lo, lo),
        };
    }
    let (lo_u, hi_u) = (usize::from(lo), usize::from(hi).min(COUNT));
    if lo_u >= hi_u {
        return (lo, lo);
    }
    // Inside the range every name shares the first k bytes, so the key below is monotonic:
    // names of length k (at most one) sort first.
    let key = |idx: usize| -> i32 { name(idx).get(k).map_or(-1, |&b| i32::from(b)) };
    let c = i32::from(c);
    let (mut a, mut b) = (lo_u, hi_u);
    while a < b {
        let m = a + (b - a) / 2;
        if key(m) < c { a = m + 1 } else { b = m }
    }
    let start = a;
    let mut b = hi_u;
    while a < b {
        let m = a + (b - a) / 2;
        if key(m) <= c { a = m + 1 } else { b = m }
    }
    (start as u16, a as u16)
}

/// Whether entry `lo` is exactly `k` bytes long (i.e. the prefix itself is a name).
pub(super) fn is_full_match(lo: u16, hi: u16, k: usize) -> bool {
    lo < hi && name_len(lo) == k
}

/// Apply the numeric character reference end rules: the code point to emit and the parse
/// error to report, if any.
pub(super) fn numeric_end(code: u32) -> (char, Option<ParseError>) {
    match code {
        0 => ('\u{FFFD}', Some(ParseError::NullCharacterReference)),
        c if c > 0x10FFFF => (
            '\u{FFFD}',
            Some(ParseError::CharacterReferenceOutsideUnicodeRange),
        ),
        0xD800..=0xDFFF => ('\u{FFFD}', Some(ParseError::SurrogateCharacterReference)),
        c if is_noncharacter(c) => (
            char::from_u32(c).unwrap_or('\u{FFFD}'),
            Some(ParseError::NoncharacterCharacterReference),
        ),
        c if c == 0x0D || (is_control(c) && !is_ascii_whitespace(c)) => {
            let mapped = match c {
                0x80 => 0x20AC,
                0x82 => 0x201A,
                0x83 => 0x0192,
                0x84 => 0x201E,
                0x85 => 0x2026,
                0x86 => 0x2020,
                0x87 => 0x2021,
                0x88 => 0x02C6,
                0x89 => 0x2030,
                0x8A => 0x0160,
                0x8B => 0x2039,
                0x8C => 0x0152,
                0x8E => 0x017D,
                0x91 => 0x2018,
                0x92 => 0x2019,
                0x93 => 0x201C,
                0x94 => 0x201D,
                0x95 => 0x2022,
                0x96 => 0x2013,
                0x97 => 0x2014,
                0x98 => 0x02DC,
                0x99 => 0x2122,
                0x9A => 0x0161,
                0x9B => 0x203A,
                0x9C => 0x0153,
                0x9E => 0x017E,
                0x9F => 0x0178,
                other => other,
            };
            (
                char::from_u32(mapped).unwrap_or('\u{FFFD}'),
                Some(ParseError::ControlCharacterReference),
            )
        }
        c => (char::from_u32(c).unwrap_or('\u{FFFD}'), None),
    }
}

/// Unicode noncharacter: U+FDD0..U+FDEF or U+xFFFE / U+xFFFF.
pub(super) fn is_noncharacter(c: u32) -> bool {
    (0xFDD0..=0xFDEF).contains(&c) || (c & 0xFFFE == 0xFFFE && c <= 0x10FFFF)
}

/// C0 control or U+007F..U+009F.
fn is_control(c: u32) -> bool {
    c <= 0x1F || (0x7F..=0x9F).contains(&c)
}

fn is_ascii_whitespace(c: u32) -> bool {
    matches!(c, 0x09 | 0x0A | 0x0C | 0x0D | 0x20)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup(s: &str) -> Option<&'static str> {
        let (mut lo, mut hi) = full_range();
        for (k, &c) in s.as_bytes().iter().enumerate() {
            (lo, hi) = narrow(lo, hi, k, c);
        }
        is_full_match(lo, hi, s.len()).then(|| value(lo))
    }

    #[test]
    fn table_is_sorted_and_lookup_works() {
        for i in 1..COUNT {
            assert!(name(i - 1) < name(i), "table not sorted at {i}");
        }
        assert_eq!(lookup("amp;"), Some("&"));
        assert_eq!(lookup("amp"), Some("&"));
        assert_eq!(lookup("notin;"), Some("\u{2209}"));
        assert_eq!(lookup("noti"), None);
        assert_eq!(lookup("CounterClockwiseContourIntegral;"), Some("\u{2233}"));
        assert_eq!(lookup("NotEqualTilde;"), Some("\u{2242}\u{338}"));
        assert_eq!(lookup("zzzz"), None);
        assert_eq!(lookup(""), None);
    }

    #[test]
    fn every_name_round_trips() {
        for i in 0..COUNT {
            let n = std::str::from_utf8(name(i)).unwrap();
            assert_eq!(lookup(n), Some(value(i as u16)), "{n}");
        }
        assert_eq!(super::super::entities_generated::LONGEST_NAME, 32);
    }

    #[test]
    fn table_size_budget() {
        let size = NAMES.len() + VALUES.len() + core::mem::size_of_val(&ENTITIES) + 2 * 129;
        assert!(size <= 48 * 1024, "entity tables take {size} bytes");
    }
}
