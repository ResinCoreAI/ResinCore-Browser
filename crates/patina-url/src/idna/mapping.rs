//! The IDNA mapping table (UTS #46 section 5), non-transitional processing.
//!
//! [`tables::MAPPING_STARTS`] holds the first code point of each range and
//! [`tables::MAPPING_VALUES`] its packed value: the status in bits 29..31 and
//! status-specific data below (see the documentation of the table).

use super::tables::{MAPPING_BLOB, MAPPING_STARTS, MAPPING_VALUES};

const VALID: u32 = 0;
const DEVIATION: u32 = 1;
const DISALLOWED: u32 = 2;
const IGNORED: u32 = 3;
const MAPPED: u32 = 4;
const MAPPED_DELTA: u32 = 5;
const MAPPED_ALT: u32 = 6;

/// The range that contains `cp`: its start and packed value.
fn lookup(cp: u32) -> (u32, u32) {
    let i = MAPPING_STARTS.partition_point(|&s| s <= cp).wrapping_sub(1);
    match (MAPPING_STARTS.get(i), MAPPING_VALUES.get(i)) {
        (Some(&start), Some(&value)) => (start, value),
        _ => (0, DISALLOWED << 29),
    }
}

/// Whether `c` is `valid` or `deviation` (allowed in a label by non-transitional
/// processing).
pub(super) fn is_valid(c: char) -> bool {
    if c.is_ascii() {
        // UseSTD3ASCIIRules=false: every ASCII code point except uppercase letters
        // is valid; uppercase letters are mapped.
        return !c.is_ascii_uppercase();
    }
    let cp = c as u32;
    let (start, value) = lookup(cp);
    match value >> 29 {
        VALID | DEVIATION => true,
        MAPPED_ALT => (cp - start) % 2 == 1,
        _ => false,
    }
}

/// Map one code point (UTS #46 step 1), appending the result to `out`.
///
/// `valid` and `deviation` code points are kept, `ignored` ones dropped and
/// `mapped` ones replaced. A `disallowed` code point is an error; since any
/// error fails the whole domain, processing can stop here.
pub(super) fn map_char(c: char, out: &mut String) -> Result<(), ()> {
    if c.is_ascii() {
        out.push(c.to_ascii_lowercase());
        return Ok(());
    }
    let cp = c as u32;
    let (start, value) = lookup(cp);
    match value >> 29 {
        VALID | DEVIATION => out.push(c),
        IGNORED => {}
        MAPPED => {
            let offset = (value & 0xFFFF) as usize;
            let len = ((value >> 16) & 0x3F) as usize;
            let s = MAPPING_BLOB.get(offset..offset + len).ok_or(())?;
            out.push_str(s);
        }
        MAPPED_DELTA => {
            let target = (value & 0x1F_FFFF) + (cp - start);
            out.push(char::from_u32(target).ok_or(())?);
        }
        MAPPED_ALT if (cp - start) % 2 == 0 => out.push(char::from_u32(cp + 1).ok_or(())?),
        MAPPED_ALT => out.push(c),
        _ => return Err(()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(s: &str) -> Option<String> {
        let mut out = String::new();
        for c in s.chars() {
            map_char(c, &mut out).ok()?;
        }
        Some(out)
    }

    #[test]
    fn statuses() {
        assert_eq!(map("AbC-_").as_deref(), Some("abc-_"));
        // Mapped by delta (full-width), alternating case pairs, blob strings.
        assert_eq!(map("\u{ff21}\u{ff3a}").as_deref(), Some("az"));
        assert_eq!(
            map("\u{100}\u{101}\u{102}").as_deref(),
            Some("\u{101}\u{101}\u{103}")
        );
        assert_eq!(map("\u{fb01}").as_deref(), Some("fi"));
        assert_eq!(map("\u{e33}").as_deref(), Some("\u{e4d}\u{e32}"));
        // Ignored, deviation, disallowed.
        assert_eq!(map("a\u{ad}b").as_deref(), Some("ab"));
        assert_eq!(
            map("\u{df}\u{3c2}\u{200c}").as_deref(),
            Some("\u{df}\u{3c2}\u{200c}")
        );
        assert_eq!(map("\u{fffd}"), None);
        assert_eq!(map("\u{378}"), None);
        assert_eq!(map("\u{10ffff}"), None);
    }

    #[test]
    fn ascii_shortcut_matches_table() {
        for b in 0u8..0x80 {
            let (_, value) = lookup(u32::from(b));
            let table_valid = matches!(value >> 29, VALID | DEVIATION);
            assert_eq!(is_valid(char::from(b)), table_valid, "{b:#x}");
            let expected = if b.is_ascii_uppercase() {
                MAPPED_DELTA
            } else {
                VALID
            };
            assert_eq!(value >> 29, expected, "{b:#x}");
        }
    }

    #[test]
    fn validity() {
        assert!(is_valid('a') && is_valid('-') && is_valid('_') && !is_valid('A'));
        assert!(is_valid('\u{101}') && !is_valid('\u{100}'));
        assert!(is_valid('\u{df}') && is_valid('\u{200d}'));
        assert!(!is_valid('\u{ad}') && !is_valid('\u{fb01}') && !is_valid('\u{fffd}'));
        assert!(is_valid('\u{e17}') && !is_valid('\u{e33}'));
    }
}
