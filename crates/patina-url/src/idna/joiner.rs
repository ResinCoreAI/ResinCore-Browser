//! The ContextJ rules for U+200C ZERO WIDTH NON-JOINER and U+200D ZERO WIDTH
//! JOINER (RFC 5892 appendix A.1 and A.2), as used by UTS #46 `CheckJoiners`.

use super::nfc::ccc;
use super::range_value;
use super::tables::BIDI_JOINING;

const ZWNJ: char = '\u{200C}';
const ZWJ: char = '\u{200D}';
/// Canonical_Combining_Class of a virama.
const VIRAMA: u8 = 9;

const JT_D: u32 = 1;
const JT_L: u32 = 2;
const JT_R: u32 = 3;
const JT_T: u32 = 4;

/// Joining_Type of `c` as stored in [`BIDI_JOINING`] (0 = U, C or none).
fn joining_type(c: char) -> u32 {
    (range_value(&BIDI_JOINING, 8, c as u32) >> 4) & 0x7
}

/// Whether every ZWNJ and ZWJ in `label` is allowed by its context.
pub(super) fn check(label: &[char]) -> bool {
    for (i, &c) in label.iter().enumerate() {
        if c != ZWNJ && c != ZWJ {
            continue;
        }
        let before = &label[..i];
        // Both rules: allowed right after a virama.
        if before.last().is_some_and(|&b| ccc(b) == VIRAMA) {
            continue;
        }
        if c == ZWJ {
            return false;
        }
        // ZWNJ: (Joining_Type:{L,D})(Joining_Type:T)* ZWNJ (Joining_Type:T)*(Joining_Type:{R,D})
        let left = before
            .iter()
            .rev()
            .map(|&b| joining_type(b))
            .find(|&t| t != JT_T);
        let right = label
            .get(i + 1..)
            .unwrap_or_default()
            .iter()
            .map(|&a| joining_type(a))
            .find(|&t| t != JT_T);
        let left_ok = matches!(left, Some(JT_L | JT_D));
        let right_ok = matches!(right, Some(JT_R | JT_D));
        if !(left_ok && right_ok) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(s: &str) -> bool {
        check(&s.chars().collect::<Vec<_>>())
    }

    #[test]
    fn rules() {
        assert!(ok("abc"));
        assert!(!ok("a\u{200c}b") && !ok("a\u{200d}b") && !ok("\u{200c}") && !ok("\u{200d}"));
        // After a virama.
        assert!(ok("\u{915}\u{94d}\u{200c}\u{937}") && ok("\u{915}\u{94d}\u{200d}\u{937}"));
        // ZWNJ between joining letters, with transparent marks around it.
        assert!(ok("\u{628}\u{200c}\u{628}"));
        assert!(ok("\u{628}\u{64e}\u{200c}\u{64e}\u{627}"));
        assert!(
            !ok("\u{627}\u{200c}\u{628}"),
            "alef joins only to the right"
        );
        assert!(!ok("\u{628}\u{200c}"));
        assert!(!ok("\u{628}\u{200d}\u{628}"), "ZWJ needs a virama");
    }

    #[test]
    fn joining_types() {
        assert_eq!(joining_type('\u{628}'), JT_D);
        assert_eq!(joining_type('\u{627}'), JT_R);
        assert_eq!(joining_type('\u{64e}'), JT_T);
        assert_eq!(joining_type('\u{a872}'), JT_L);
        assert_eq!(joining_type('a'), 0);
    }
}
