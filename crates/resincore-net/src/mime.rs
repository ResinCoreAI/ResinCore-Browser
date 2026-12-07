//! `Content-Type` parsing per the MIME Sniffing Standard, "parse a MIME
//! type" (<https://mimesniff.spec.whatwg.org/#parse-a-mime-type>).
//!
//! Only what the browser needs is kept: the essence (`type/subtype`,
//! lowercased) and the `charset` parameter. Parameters are still parsed in
//! full so that `charset` is found exactly as the standard finds it
//! (quoted strings, the first valid occurrence wins, malformed parameters
//! are skipped).

/// A parsed `Content-Type` value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContentType {
    /// `type/subtype` in ASCII lowercase, e.g. `text/html`.
    pub essence: String,
    /// The `charset` parameter value as sent (not lowercased), if present
    /// and valid. Quoted values are unquoted.
    pub charset: Option<String>,
}

/// Parse a `Content-Type` header value. Returns `None` when the value is
/// not a valid MIME type (empty or non-token type or subtype, no `/`).
///
/// ```
/// use resincore_net::mime::parse_content_type;
/// let ct = parse_content_type("Text/HTML; Charset=\"TIS-620\"").unwrap();
/// assert_eq!(ct.essence, "text/html");
/// assert_eq!(ct.charset.as_deref(), Some("TIS-620"));
/// ```
pub fn parse_content_type(value: &str) -> Option<ContentType> {
    // 1. Remove leading and trailing HTTP whitespace.
    let input = value.trim_matches(is_http_whitespace);
    let mut p = Cursor { s: input, pos: 0 };

    // 3–6. type, then '/'.
    let ty = p.collect(|c| c != '/');
    if ty.is_empty() || !ty.chars().all(is_token_char) || p.at_end() {
        return None;
    }
    p.advance();

    // 7–9. subtype up to ';', trailing whitespace removed.
    let subtype = p.collect(|c| c != ';').trim_end_matches(is_http_whitespace);
    if subtype.is_empty() || !subtype.chars().all(is_token_char) {
        return None;
    }

    let mut essence = String::with_capacity(ty.len() + 1 + subtype.len());
    essence.push_str(ty);
    essence.push('/');
    essence.push_str(subtype);
    essence.make_ascii_lowercase();

    // 11. Parameters.
    let mut charset: Option<String> = None;
    while !p.at_end() {
        p.advance(); // ';'
        p.collect(is_http_whitespace);
        let name = p.collect(|c| c != ';' && c != '=');
        if let Some(c) = p.peek() {
            if c == ';' {
                continue;
            }
            p.advance(); // '='
        }
        if p.at_end() {
            break;
        }
        let param_value = if p.peek() == Some('"') {
            let v = p.collect_quoted_string();
            p.collect(|c| c != ';');
            v
        } else {
            let v = p.collect(|c| c != ';').trim_end_matches(is_http_whitespace);
            if v.is_empty() {
                continue;
            }
            v.to_owned()
        };
        if charset.is_none()
            && name.eq_ignore_ascii_case("charset")
            && param_value.chars().all(is_quoted_string_token_char)
        {
            charset = Some(param_value);
        }
    }
    Some(ContentType { essence, charset })
}

/// HTTP whitespace: TAB, LF, CR, SPACE.
fn is_http_whitespace(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | ' ')
}

/// HTTP token code point (RFC 9110 `tchar`).
fn is_token_char(c: char) -> bool {
    c.is_ascii() && crate::http1::is_tchar(c as u8)
}

/// HTTP quoted-string token code point: TAB, U+0020–U+007E, U+0080–U+00FF.
fn is_quoted_string_token_char(c: char) -> bool {
    matches!(c, '\t' | ' '..='~' | '\u{80}'..='\u{FF}')
}

struct Cursor<'a> {
    s: &'a str,
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn at_end(&self) -> bool {
        self.pos >= self.s.len()
    }

    fn peek(&self) -> Option<char> {
        self.s.get(self.pos..)?.chars().next()
    }

    fn advance(&mut self) {
        if let Some(c) = self.peek() {
            self.pos += c.len_utf8();
        }
    }

    /// Collect a sequence of code points matching `pred`.
    fn collect(&mut self, pred: impl Fn(char) -> bool) -> &'a str {
        let rest = self.s.get(self.pos..).unwrap_or("");
        let len = rest.find(|c| !pred(c)).unwrap_or(rest.len());
        self.pos += len;
        rest.get(..len).unwrap_or("")
    }

    /// "Collect an HTTP quoted string" (Fetch) with the extract-value flag.
    /// The cursor is at the opening `"`.
    fn collect_quoted_string(&mut self) -> String {
        let mut value = String::new();
        self.advance(); // '"'
        loop {
            value.push_str(self.collect(|c| c != '"' && c != '\\'));
            let Some(c) = self.peek() else { break };
            self.advance();
            if c == '\\' {
                match self.peek() {
                    None => {
                        value.push('\\');
                        break;
                    }
                    Some(escaped) => {
                        value.push(escaped);
                        self.advance();
                    }
                }
            } else {
                break; // closing '"'
            }
        }
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ct(essence: &str, charset: Option<&str>) -> Option<ContentType> {
        Some(ContentType {
            essence: essence.to_owned(),
            charset: charset.map(str::to_owned),
        })
    }

    #[test]
    fn table() {
        let cases: &[(&str, Option<ContentType>)] = &[
            // Plain and case-folded essences.
            ("text/html", ct("text/html", None)),
            ("TEXT/HTML", ct("text/html", None)),
            ("  text/plain \t", ct("text/plain", None)),
            ("application/xhtml+xml", ct("application/xhtml+xml", None)),
            // charset, unquoted and quoted; the value keeps its case.
            ("text/html;charset=utf-8", ct("text/html", Some("utf-8"))),
            (
                "text/html; Charset=TIS-620",
                ct("text/html", Some("TIS-620")),
            ),
            (
                "text/html; CHARSET=\"windows-874\"",
                ct("text/html", Some("windows-874")),
            ),
            (
                "text/html;charset=\"a\\\"b\"",
                ct("text/html", Some("a\"b")),
            ),
            (
                "text/html;charset=\"utf-8\" junk",
                ct("text/html", Some("utf-8")),
            ),
            ("text/html;charset=\"utf-8", ct("text/html", Some("utf-8"))),
            ("text/html;charset=\"x\\", ct("text/html", Some("x\\"))),
            ("text/html;charset=utf-8   ", ct("text/html", Some("utf-8"))),
            ("text/html ;charset=utf-8", ct("text/html", Some("utf-8"))),
            ("text/html;  charset=utf-8", ct("text/html", Some("utf-8"))),
            // Duplicate parameters: the first valid one wins.
            (
                "text/html;charset=gbk;charset=windows-1255",
                ct("text/html", Some("gbk")),
            ),
            (
                "text/html;charset=;charset=koi8-r",
                ct("text/html", Some("koi8-r")),
            ),
            (
                "text/html;charset;charset=koi8-r",
                ct("text/html", Some("koi8-r")),
            ),
            (
                "text/html;charset=\"\";charset=koi8-r",
                ct("text/html", Some("")),
            ),
            // Malformed parameters are skipped, the type survives.
            ("text/html;charset =utf-8", ct("text/html", None)),
            ("text/html;charset", ct("text/html", None)),
            ("text/html;charset=", ct("text/html", None)),
            ("text/html;;;", ct("text/html", None)),
            ("text/html;=utf-8", ct("text/html", None)),
            ("text/html;charset=\u{0100}", ct("text/html", None)),
            (
                "text/html;charset=caf\u{e9}",
                ct("text/html", Some("caf\u{e9}")),
            ),
            (
                "text/html;x=1;charset=utf-8",
                ct("text/html", Some("utf-8")),
            ),
            // Not a MIME type at all.
            ("", None),
            ("   ", None),
            ("text", None),
            ("text/", None),
            ("/html", None),
            ("text /html", None),
            ("text/ html", None),
            ("te(xt/html", None),
            ("text/ht ml", None),
            ("t\u{e9}xt/html", None),
            (";charset=utf-8", None),
            ("text/;charset=utf-8", None),
        ];
        for (input, expected) in cases {
            assert_eq!(&parse_content_type(input), expected, "input {input:?}");
        }
    }
}
