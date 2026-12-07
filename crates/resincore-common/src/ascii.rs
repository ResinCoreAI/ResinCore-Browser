//! ASCII helpers with HTML semantics (phase-1 design §4.3).

/// ASCII lowercase of one byte; bytes outside `A..=Z` are returned unchanged.
#[inline]
pub const fn lower(b: u8) -> u8 {
    b.to_ascii_lowercase()
}

/// ASCII uppercase of one byte; bytes outside `a..=z` are returned unchanged.
#[inline]
pub const fn upper(b: u8) -> u8 {
    b.to_ascii_uppercase()
}

/// ASCII case-insensitive equality ("ASCII case-insensitive match" in the HTML Standard).
#[inline]
pub fn eq_ignore_case(a: &[u8], b: &[u8]) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// ASCII whitespace as the HTML Standard defines it: TAB, LF, FF, CR, SPACE.
#[inline]
pub const fn is_whitespace(b: u8) -> bool {
    matches!(b, b'\t' | b'\n' | b'\x0C' | b'\r' | b' ')
}

/// `true` for `A..=Z` and `a..=z`.
#[inline]
pub const fn is_alpha(b: u8) -> bool {
    b.is_ascii_alphabetic()
}

/// `true` for `A..=Z`, `a..=z` and `0..=9`.
#[inline]
pub const fn is_alphanumeric(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

/// `true` if `s` contains an ASCII uppercase letter (callers lowercase before interning).
#[inline]
pub fn has_upper(s: &[u8]) -> bool {
    s.iter().any(u8::is_ascii_uppercase)
}

/// Strip leading and trailing HTML ASCII whitespace.
pub fn trim_whitespace(s: &[u8]) -> &[u8] {
    let start = s.iter().position(|&b| !is_whitespace(b)).unwrap_or(s.len());
    let end = s
        .iter()
        .rposition(|&b| !is_whitespace(b))
        .map_or(start, |i| i + 1);
    s.get(start..end).unwrap_or(&[])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitespace_is_html_set() {
        for b in 0u8..=255 {
            let expect = matches!(b, 9 | 10 | 12 | 13 | 32);
            assert_eq!(is_whitespace(b), expect, "byte {b}");
        }
        // VT (0x0B) is *not* HTML whitespace.
        assert!(!is_whitespace(0x0B));
    }

    #[test]
    fn case_helpers() {
        assert_eq!(lower(b'A'), b'a');
        assert_eq!(lower(b'z'), b'z');
        assert_eq!(lower(0xC4), 0xC4);
        assert_eq!(upper(b'q'), b'Q');
        assert!(eq_ignore_case(b"DiV", b"div"));
        assert!(!eq_ignore_case(b"div", "dív".as_bytes()));
        assert!(!eq_ignore_case(b"div", b"di"));
        assert!(has_upper(b"foreignObject"));
        assert!(!has_upper(b"foreignobject"));
        assert!(is_alpha(b'x') && !is_alpha(b'1'));
        assert!(is_alphanumeric(b'1') && !is_alphanumeric(b'-'));
    }

    #[test]
    fn trim() {
        assert_eq!(trim_whitespace(b" \t a b \r\n"), b"a b");
        assert_eq!(trim_whitespace(b"   "), b"");
        assert_eq!(trim_whitespace(b""), b"");
        assert_eq!(trim_whitespace(b"x"), b"x");
    }
}
