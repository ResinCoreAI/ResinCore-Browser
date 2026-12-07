//! Character classes of the lexical grammar (ECMA-262 §12).

use crate::unicode_tables::{ID_CONTINUE, ID_START};

fn in_ranges(table: &[(u32, u32)], c: u32) -> bool {
    table
        .binary_search_by(|&(a, b)| {
            if c < a {
                std::cmp::Ordering::Greater
            } else if c > b {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

/// `IdentifierStartChar`: `ID_Start`, `$`, `_`.
pub(crate) fn is_id_start(c: char) -> bool {
    if c.is_ascii() {
        c.is_ascii_alphabetic() || c == '$' || c == '_'
    } else {
        in_ranges(&ID_START, c as u32)
    }
}

/// `IdentifierPartChar`: `ID_Continue`, `$`, ZWNJ, ZWJ.
pub(crate) fn is_id_continue(c: char) -> bool {
    if c.is_ascii() {
        c.is_ascii_alphanumeric() || c == '$' || c == '_'
    } else {
        c == '\u{200C}' || c == '\u{200D}' || in_ranges(&ID_CONTINUE, c as u32)
    }
}

/// `WhiteSpace`: TAB, VT, FF, ZWNBSP and `Zs` (U+180E is not `Zs` since Unicode 6.3).
pub(crate) fn is_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\u{B}' | '\u{C}' | ' ' | '\u{A0}' | '\u{FEFF}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}'
    )
}

/// `LineTerminator`.
pub(crate) fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes() {
        assert!(is_id_start('a') && is_id_start('$') && is_id_start('_'));
        assert!(!is_id_start('1') && is_id_continue('1'));
        assert!(is_id_start('ก') && is_id_continue('\u{0E31}'));
        assert!(!is_id_start('\u{0E31}'));
        assert!(!is_id_start('\u{2E2F}') && !is_id_continue('\u{2E2F}'));
        assert!(is_id_start('\u{2118}') && is_id_continue('\u{00B7}'));
        assert!(is_whitespace('\u{3000}') && !is_whitespace('\u{180E}'));
    }
}
