//! Text encoders for form submission (phase-3 design §9.2, WP-IX): UTF-8, the 28 single-byte
//! encodings and x-user-defined, with the HTML error mode (a character the encoding cannot
//! represent becomes `&#N;`), plus the `application/x-www-form-urlencoded` serializer of the
//! URL Standard.
//!
//! - [`Encoding::output_encoding`] is the HTML Standard's "get an output encoding" (UTF-16 and
//!   replacement submit as UTF-8).
//! - The CJK multi-byte encodings have no encoder in phase 3: [`Encoding::encode_html`] falls
//!   back to UTF-8 for them ([`Encoding::has_encoder`] is `false`).
//!
//! Nothing here panics; output grows linearly with the input (at most 12 bytes per character
//! for `&#1114111;`, 3 percent-encoded bytes per byte).

use crate::{Encoding, Kind, UTF_8};

impl Encoding {
    /// "Get an output encoding" (HTML Standard): UTF-8 for UTF-16LE, UTF-16BE and
    /// replacement, the encoding itself otherwise.
    pub fn output_encoding(&'static self) -> &'static Encoding {
        match self.kind {
            Kind::Utf16Le | Kind::Utf16Be | Kind::Replacement => &UTF_8,
            _ => self,
        }
    }

    /// Whether [`Encoding::encode_html`] encodes in this encoding itself (false for the CJK
    /// multi-byte encodings and the encodings whose output encoding is UTF-8 anyway).
    pub fn has_encoder(&'static self) -> bool {
        matches!(
            self.kind,
            Kind::Utf8 | Kind::SingleByte(_) | Kind::XUserDefined
        )
    }

    /// Encode `text` into `out` (appended) in this encoding's output encoding with the HTML
    /// error mode: every character the encoding cannot represent is written as `&#N;` (N in
    /// decimal). Encodings without an encoder write UTF-8.
    pub fn encode_html(&'static self, text: &str, out: &mut Vec<u8>) {
        match self.output_encoding().kind {
            Kind::SingleByte(table) => {
                for c in text.chars() {
                    match single_byte(table, c) {
                        Some(b) => out.push(b),
                        None => ncr(c, out),
                    }
                }
            }
            Kind::XUserDefined => {
                for c in text.chars() {
                    let cp = c as u32;
                    if cp < 0x80 {
                        out.push(cp as u8);
                    } else if (0xF780..=0xF7FF).contains(&cp) {
                        out.push((cp - 0xF780 + 0x80) as u8);
                    } else {
                        ncr(c, out);
                    }
                }
            }
            _ => out.extend_from_slice(text.as_bytes()),
        }
    }
}

/// The byte for `c` in a single-byte encoding, if it has one.
fn single_byte(table: &[u16; 128], c: char) -> Option<u8> {
    let cp = c as u32;
    if cp < 0x80 {
        return Some(cp as u8);
    }
    if cp > 0xFFFF {
        return None;
    }
    // 0xFFFF marks unmapped bytes; no character maps to it.
    let cp = cp as u16;
    if cp == 0xFFFF {
        return None;
    }
    table.iter().position(|&t| t == cp).map(|i| 0x80 | i as u8)
}

/// `&#N;` for `c`.
fn ncr(c: char, out: &mut Vec<u8>) {
    out.extend_from_slice(b"&#");
    out.extend_from_slice((c as u32).to_string().as_bytes());
    out.push(b';');
}

/// Percent-encode `bytes` with the `application/x-www-form-urlencoded` percent-encode set,
/// space as `+` (URL Standard).
fn urlencode_bytes(bytes: &[u8], out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &b in bytes {
        match b {
            b' ' => out.push('+'),
            b'*' | b'-' | b'.' | b'_' | b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' => {
                out.push(char::from(b));
            }
            _ => {
                out.push('%');
                out.push(char::from(HEX[usize::from(b >> 4)]));
                out.push(char::from(HEX[usize::from(b & 0xF)]));
            }
        }
    }
}

/// The `application/x-www-form-urlencoded` serializer (URL Standard) with an encoding
/// override: `name=value` pairs joined by `&`, each side encoded with
/// [`Encoding::encode_html`] in `encoding` and percent-encoded (space as `+`). The result is
/// ASCII. Newline normalization of the values is the caller's job (HTML "construct the entry
/// list").
pub fn urlencoded_serialize<'a>(
    pairs: impl IntoIterator<Item = (&'a str, &'a str)>,
    encoding: &'static Encoding,
) -> String {
    let mut out = String::new();
    let mut buf = Vec::new();
    for (i, (name, value)) in pairs.into_iter().enumerate() {
        if i > 0 {
            out.push('&');
        }
        buf.clear();
        encoding.encode_html(name, &mut buf);
        urlencode_bytes(&buf, &mut out);
        out.push('=');
        buf.clear();
        encoding.encode_html(value, &mut buf);
        urlencode_bytes(&buf, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GBK, UTF_16LE, WINDOWS_874, WINDOWS_1252, X_USER_DEFINED};

    fn enc(e: &'static Encoding, s: &str) -> Vec<u8> {
        let mut v = Vec::new();
        e.encode_html(s, &mut v);
        v
    }

    #[test]
    fn thai_in_windows_874() {
        assert_eq!(enc(&WINDOWS_874, "กข a"), vec![0xA1, 0xA2, b' ', b'a']);
        // ฿ U+0E3F is 0xDF; € U+20AC is 0x80.
        assert_eq!(enc(&WINDOWS_874, "฿€"), vec![0xDF, 0x80]);
        // Not in windows-874: HTML error mode.
        assert_eq!(enc(&WINDOWS_874, "é😀"), b"&#233;&#128512;".to_vec());
        // Every mapped byte round-trips through the decoder.
        for b in 0x80u8..=0xFF {
            let byte = [b];
            let (s, bad) = WINDOWS_874.decode(&byte);
            if !bad {
                assert_eq!(enc(&WINDOWS_874, &s), vec![b], "byte {b:#x}");
            }
        }
    }

    #[test]
    fn output_encodings() {
        assert_eq!(UTF_16LE.output_encoding(), &UTF_8);
        assert_eq!(WINDOWS_874.output_encoding(), &WINDOWS_874);
        assert_eq!(enc(&UTF_16LE, "ก"), "ก".as_bytes());
        assert!(!GBK.has_encoder());
        assert_eq!(enc(&GBK, "ก"), "ก".as_bytes());
        assert_eq!(
            enc(&X_USER_DEFINED, "a\u{F780}\u{F7FF}é"),
            b"a\x80\xFF&#233;"
        );
        assert_eq!(enc(&WINDOWS_1252, "\u{FFFF}"), b"&#65535;");
    }

    #[test]
    fn urlencoded() {
        let pairs = [("q", "ก ข"), ("a b", "x&y=z*-._~+")];
        assert_eq!(
            urlencoded_serialize(pairs, &UTF_8),
            "q=%E0%B8%81+%E0%B8%82&a+b=x%26y%3Dz*-._%7E%2B"
        );
        assert_eq!(
            urlencoded_serialize([("q", "กé")], &WINDOWS_874),
            "q=%A1%26%23233%3B"
        );
        assert_eq!(urlencoded_serialize([], &UTF_8), "");
        assert_eq!(urlencoded_serialize([("", "")], &UTF_8), "=");
    }
}
