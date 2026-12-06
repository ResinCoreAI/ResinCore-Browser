//! The Bidi rule of RFC 5893 section 2, as used by UTS #46 `CheckBidi`.
//!
//! It applies to every label of a "Bidi domain name": a domain with at least one
//! code point of Bidi_Class R, AL or AN (UTS #46 section 4.1, RFC 5893 section 1.4).

use super::range_value;
use super::tables::BIDI_JOINING;

const L: u8 = 0;
const R: u8 = 1;
const AL: u8 = 2;
const AN: u8 = 3;
const EN: u8 = 4;
const ES: u8 = 5;
const CS: u8 = 6;
const ET: u8 = 7;
const ON: u8 = 8;
const BN: u8 = 9;
const NSM: u8 = 10;

/// Bidi_Class of `c` as stored in [`BIDI_JOINING`] (11 = any class not listed above).
fn class(c: char) -> u8 {
    (range_value(&BIDI_JOINING, 8, c as u32) & 0xF) as u8
}

/// Whether `c` makes a domain a Bidi domain name (Bidi_Class R, AL or AN).
pub(super) fn is_rtl(c: char) -> bool {
    !c.is_ascii() && matches!(class(c), R | AL | AN)
}

/// Whether a label satisfies the six conditions of RFC 5893 section 2.
/// Empty labels (such as the root label after a trailing dot) are accepted.
pub(super) fn check(label: &[char]) -> bool {
    let mut classes = label.iter().map(|&c| class(c));
    let Some(first) = classes.next() else {
        return true;
    };
    // 1. The first character must be L, R or AL.
    let rtl = match first {
        R | AL => true,
        L => false,
        _ => return false,
    };
    let mut last = first;
    let (mut has_en, mut has_an) = (false, false);
    for cls in classes {
        // 2. / 5. Allowed classes.
        let allowed = if rtl {
            matches!(cls, R | AL | AN | EN | ES | CS | ET | ON | BN | NSM)
        } else {
            matches!(cls, L | EN | ES | CS | ET | ON | BN | NSM)
        };
        if !allowed {
            return false;
        }
        has_en |= cls == EN;
        has_an |= cls == AN;
        if cls != NSM {
            last = cls;
        }
    }
    if rtl {
        // 3. End with R, AL, EN or AN, then any NSM; 4. not both EN and AN.
        matches!(last, R | AL | EN | AN) && !(has_en && has_an)
    } else {
        // 6. End with L or EN, then any NSM.
        matches!(last, L | EN)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(s: &str) -> bool {
        check(&s.chars().collect::<Vec<_>>())
    }

    #[test]
    fn classes() {
        assert_eq!(class('a'), L);
        assert_eq!(class('1'), EN);
        assert_eq!(class('-'), ES);
        assert_eq!(class('\u{5d0}'), R);
        assert_eq!(class('\u{627}'), AL);
        assert_eq!(class('\u{661}'), AN);
        assert_eq!(class('\u{300}'), NSM);
        assert_eq!(class(' '), 11);
        assert!(is_rtl('\u{5d0}') && is_rtl('\u{661}') && !is_rtl('a') && !is_rtl('\u{e01}'));
    }

    #[test]
    fn rules() {
        assert!(ok("abc") && ok("a1") && ok("a\u{300}") && ok(""));
        assert!(!ok("1a"), "rule 1");
        assert!(ok("\u{5d0}\u{5d1}") && ok("\u{5d0}1") && ok("\u{627}\u{661}"));
        assert!(!ok("\u{5d0}a"), "rule 2");
        assert!(!ok("\u{5d0}-"), "rule 3");
        assert!(ok("\u{5d0}\u{5b7}"), "rule 3 allows trailing NSM");
        assert!(!ok("\u{627}1\u{661}"), "rule 4");
        assert!(!ok("a\u{5d0}"), "rule 5");
        assert!(!ok("a-"), "rule 6");
    }
}
