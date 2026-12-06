//! Percent-encoding and percent-decoding as defined by the URL Standard
//! (<https://url.spec.whatwg.org/#percent-encoded-bytes>).

/// A percent-encode set: returns `true` for code points that must be encoded.
pub(crate) type EncodeSet = fn(char) -> bool;

/// The C0 control percent-encode set: C0 controls and everything above U+007E.
pub(crate) fn c0_control(c: char) -> bool {
    !(' '..='~').contains(&c)
}

/// The fragment percent-encode set.
pub(crate) fn fragment(c: char) -> bool {
    c0_control(c) || matches!(c, ' ' | '"' | '<' | '>' | '`')
}

/// The query percent-encode set.
pub(crate) fn query(c: char) -> bool {
    c0_control(c) || matches!(c, ' ' | '"' | '#' | '<' | '>')
}

/// The special-query percent-encode set (query set plus `'`).
pub(crate) fn special_query(c: char) -> bool {
    query(c) || c == '\''
}

/// The path percent-encode set.
pub(crate) fn path(c: char) -> bool {
    query(c) || matches!(c, '?' | '^' | '`' | '{' | '}')
}

/// The userinfo percent-encode set.
pub(crate) fn userinfo(c: char) -> bool {
    path(c) || matches!(c, '/' | ':' | ';' | '=' | '@' | '[' | '\\' | ']' | '|')
}

/// UTF-8 percent-encode a single code point into `out` using `set`.
pub(crate) fn encode_char(c: char, set: EncodeSet, out: &mut String) {
    if set(c) {
        let mut buf = [0u8; 4];
        for &b in c.encode_utf8(&mut buf).as_bytes() {
            push_byte(b, out);
        }
    } else {
        out.push(c);
    }
}

/// UTF-8 percent-encode every code point of `input` into `out` using `set`.
pub(crate) fn encode_str(input: &str, set: EncodeSet, out: &mut String) {
    for c in input.chars() {
        encode_char(c, set, out);
    }
}

fn push_byte(b: u8, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    out.push('%');
    out.push(char::from(HEX[usize::from(b >> 4)]));
    out.push(char::from(HEX[usize::from(b & 0x0F)]));
}

fn hex_value(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Percent-decode a string into bytes. Malformed sequences (a `%` not followed
/// by two hex digits) are passed through unchanged.
pub(crate) fn percent_decode(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_value(bytes[i + 1]), hex_value(bytes[i + 2])) {
                out.push(h << 4 | l);
                i += 3;
                continue;
            }
        }
        out.push(b);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_by_set() {
        let mut s = String::new();
        encode_str("a b\"#<>?`{}^", path, &mut s);
        assert_eq!(s, "a%20b%22%23%3C%3E%3F%60%7B%7D%5E");
        let mut s = String::new();
        encode_str("a b'", special_query, &mut s);
        assert_eq!(s, "a%20b%27");
        let mut s = String::new();
        encode_str("a b'", query, &mut s);
        assert_eq!(s, "a%20b'");
        let mut s = String::new();
        encode_str("u:p@h", userinfo, &mut s);
        assert_eq!(s, "u%3Ap%40h");
        let mut s = String::new();
        encode_str("\u{e9}\u{0}", c0_control, &mut s);
        assert_eq!(s, "%C3%A9%00");
        let mut s = String::new();
        encode_str("a`b c", fragment, &mut s);
        assert_eq!(s, "a%60b%20c");
    }

    #[test]
    fn decodes() {
        assert_eq!(percent_decode("a%20b"), b"a b");
        assert_eq!(percent_decode("%zz%4"), b"%zz%4");
        assert_eq!(percent_decode("%e0%b8%97"), "\u{e17}".as_bytes());
        assert_eq!(percent_decode("%"), b"%");
        assert_eq!(percent_decode("%4"), b"%4");
        assert_eq!(percent_decode("%41"), b"A");
    }
}
