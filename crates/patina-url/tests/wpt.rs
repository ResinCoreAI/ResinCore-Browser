//! Data-driven tests from the Web Platform Tests files
//! `url/resources/urltestdata.json` and `url/resources/toascii.json`
//! (vendored in `tests/data/`).
//!
//! For `urltestdata.json`, each case is parsed (optionally against a base)
//! and every component is compared with the expected value. For
//! `toascii.json`, each input is used as the host of `https://<input>/x` and
//! the resulting host (or failure) is compared.
//!
//! Cases listed in [`SKIP`] / [`SKIP_TOASCII`] are known gaps with a
//! documented reason; they are reported but do not fail the test. A skipped
//! case that starts passing *does* fail the test, so the lists stay accurate.

use patina_url::Url;
use std::collections::BTreeMap;

/// `urltestdata.json` inputs that are expected to fail, with the reason.
/// Currently empty: every case passes.
const SKIP: &[(&str, &str)] = &[];

/// `toascii.json` inputs that are expected to fail, with the reason.
const SKIP_TOASCII: &[(&str, &str)] = &[
    // CheckBidi (the RFC 5893 Bidi rule) is not implemented.
    ("\u{64a}a", "needs the UTS #46 Bidi rule"),
    ("look\u{5be}out.net", "needs the UTS #46 Bidi rule"),
    // NFC normalization is not implemented.
    ("=\u{338}", "needs NFC normalization"),
    ("<\u{338}", "needs NFC normalization"),
    (">\u{338}", "needs NFC normalization"),
    ("=\u{ad}\u{338}", "needs NFC normalization"),
    ("<\u{ad}\u{338}", "needs NFC normalization"),
    (">\u{ad}\u{338}", "needs NFC normalization"),
    ("look\u{341}out.net", "needs NFC normalization"),
    ("\u{2f868}.com", "needs NFC normalization"),
    ("\u{9dc}.com", "needs NFC normalization"),
    ("foo\u{300}.bar.com", "needs NFC normalization"),
    // Mappings from the full UTS #46 table that are not carried.
    (
        "www\u{2025}lookout.net",
        "needs the full UTS #46 mapping table",
    ),
    (
        "www.lookout.net\u{2a74}80",
        "needs the full UTS #46 mapping table",
    ),
    // Unassigned code points are not detected.
    ("\u{378}.net", "needs Unicode unassigned code point data"),
];

// ---------------------------------------------------------------------------
// A tiny JSON reader (test-only).
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum Json {
    Null,
    Bool(bool),
    Number,
    String(String),
    Array(Vec<Json>),
    Object(BTreeMap<String, Json>),
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    fn ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&self) -> u8 {
        self.bytes[self.pos]
    }

    fn expect(&mut self, b: u8) {
        assert_eq!(
            self.peek(),
            b,
            "JSON: expected {:?} at {}",
            b as char,
            self.pos
        );
        self.pos += 1;
    }

    fn literal(&mut self, word: &str, value: Json) -> Json {
        assert!(
            self.bytes[self.pos..].starts_with(word.as_bytes()),
            "JSON: bad literal"
        );
        self.pos += word.len();
        value
    }

    fn value(&mut self) -> Json {
        self.ws();
        match self.peek() {
            b'n' => self.literal("null", Json::Null),
            b't' => self.literal("true", Json::Bool(true)),
            b'f' => self.literal("false", Json::Bool(false)),
            b'"' => Json::String(self.string()),
            b'[' => {
                self.pos += 1;
                let mut items = Vec::new();
                self.ws();
                if self.peek() == b']' {
                    self.pos += 1;
                    return Json::Array(items);
                }
                loop {
                    items.push(self.value());
                    self.ws();
                    if self.peek() == b',' {
                        self.pos += 1;
                    } else {
                        self.expect(b']');
                        return Json::Array(items);
                    }
                }
            }
            b'{' => {
                self.pos += 1;
                let mut map = BTreeMap::new();
                self.ws();
                if self.peek() == b'}' {
                    self.pos += 1;
                    return Json::Object(map);
                }
                loop {
                    self.ws();
                    let key = self.string();
                    self.ws();
                    self.expect(b':');
                    let v = self.value();
                    map.insert(key, v);
                    self.ws();
                    if self.peek() == b',' {
                        self.pos += 1;
                    } else {
                        self.expect(b'}');
                        return Json::Object(map);
                    }
                }
            }
            _ => {
                let start = self.pos;
                while self.pos < self.bytes.len()
                    && matches!(self.peek(), b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
                {
                    self.pos += 1;
                }
                let text = std::str::from_utf8(&self.bytes[start..self.pos]).unwrap();
                let _: f64 = text.parse().expect("JSON: bad number");
                Json::Number
            }
        }
    }

    fn hex4(&mut self) -> u32 {
        let text = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4]).unwrap();
        self.pos += 4;
        u32::from_str_radix(text, 16).expect("JSON: bad \\u escape")
    }

    /// Reads a string. Lone surrogates become U+FFFD, as when a JavaScript
    /// string is converted to a USVString.
    fn string(&mut self) -> String {
        self.expect(b'"');
        let mut out = String::new();
        loop {
            let b = self.peek();
            match b {
                b'"' => {
                    self.pos += 1;
                    return out;
                }
                b'\\' => {
                    self.pos += 1;
                    let e = self.peek();
                    self.pos += 1;
                    match e {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hi = self.hex4();
                            if (0xD800..0xDC00).contains(&hi)
                                && self.bytes[self.pos..].starts_with(b"\\u")
                            {
                                let save = self.pos;
                                self.pos += 2;
                                let lo = self.hex4();
                                if (0xDC00..0xE000).contains(&lo) {
                                    let cp = 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00);
                                    out.push(char::from_u32(cp).unwrap());
                                    continue;
                                }
                                self.pos = save;
                            }
                            out.push(char::from_u32(hi).unwrap_or('\u{FFFD}'));
                        }
                        _ => panic!("JSON: bad escape"),
                    }
                }
                _ => {
                    // Copy one UTF-8 encoded code point.
                    let len = match b {
                        0x00..=0x7F => 1,
                        0xC0..=0xDF => 2,
                        0xE0..=0xEF => 3,
                        _ => 4,
                    };
                    out.push_str(
                        std::str::from_utf8(&self.bytes[self.pos..self.pos + len]).unwrap(),
                    );
                    self.pos += len;
                }
            }
        }
    }
}

fn parse_json(text: &str) -> Json {
    let mut r = Reader {
        bytes: text.as_bytes(),
        pos: 0,
    };
    let v = r.value();
    r.ws();
    assert_eq!(r.pos, r.bytes.len(), "JSON: trailing data");
    v
}

// ---------------------------------------------------------------------------
// The test.
// ---------------------------------------------------------------------------

fn get<'a>(obj: &'a BTreeMap<String, Json>, key: &str) -> Option<&'a str> {
    match obj.get(key) {
        Some(Json::String(s)) => Some(s),
        _ => None,
    }
}

/// Runs one case; returns a description of the mismatch on failure.
fn run_case(case: &BTreeMap<String, Json>) -> Result<(), String> {
    let input = get(case, "input").expect("case without input");
    let base = get(case, "base");
    let expect_failure = matches!(case.get("failure"), Some(Json::Bool(true)));

    let result = match base {
        None => Url::parse(input),
        Some(b) => match Url::parse(b) {
            Ok(base) => base.join(input),
            Err(e) => {
                return if expect_failure {
                    Ok(())
                } else {
                    Err(format!("base {b:?} failed to parse: {e}"))
                };
            }
        },
    };

    let url = match (result, expect_failure) {
        (Err(_), true) => return Ok(()),
        (Ok(url), true) => return Err(format!("expected failure, got {:?}", url.as_str())),
        (Err(e), false) => return Err(format!("unexpected failure: {e}")),
        (Ok(url), false) => url,
    };

    let port = url.port().map(|p| p.to_string()).unwrap_or_default();
    let hostname = url.host_str().unwrap_or("").to_owned();
    let host = if port.is_empty() {
        hostname.clone()
    } else {
        format!("{hostname}:{port}")
    };
    let search = match url.query() {
        Some(q) if !q.is_empty() => format!("?{q}"),
        _ => String::new(),
    };
    let hash = match url.fragment() {
        Some(f) if !f.is_empty() => format!("#{f}"),
        _ => String::new(),
    };
    let actual = [
        ("href", url.as_str().to_owned()),
        ("protocol", format!("{}:", url.scheme())),
        ("username", url.username().to_owned()),
        ("password", url.password().unwrap_or("").to_owned()),
        ("host", host),
        ("hostname", hostname),
        ("port", port),
        ("pathname", url.path().to_owned()),
        ("search", search),
        ("hash", hash),
        ("origin", url.origin().ascii_serialization()),
    ];
    let mut mismatches = Vec::new();
    for (key, value) in actual {
        if let Some(expected) = get(case, key) {
            if expected != value {
                mismatches.push(format!("{key}: expected {expected:?}, got {value:?}"));
            }
        }
    }
    if mismatches.is_empty() {
        Ok(())
    } else {
        Err(mismatches.join("; "))
    }
}

#[test]
fn wpt_urltestdata() {
    let text = include_str!("data/urltestdata.json");
    let Json::Array(items) = parse_json(text) else {
        panic!("urltestdata.json is not an array");
    };

    let mut total = 0;
    let mut passed = 0;
    let mut skipped = Vec::new();
    let mut failures = Vec::new();
    let mut unexpected_passes = Vec::new();

    for item in &items {
        let Json::Object(case) = item else {
            continue; // comment strings
        };
        total += 1;
        let input = get(case, "input").unwrap_or("");
        let base = get(case, "base").unwrap_or("<none>");
        let skip = SKIP.iter().find(|(i, _)| *i == input);
        match (run_case(case), skip) {
            (Ok(()), None) => passed += 1,
            (Ok(()), Some(_)) => {
                passed += 1;
                unexpected_passes.push(format!("{input:?}"));
            }
            (Err(msg), Some((_, reason))) => {
                skipped.push(format!("{input:?} (base {base:?}): {reason}: {msg}"));
            }
            (Err(msg), None) => failures.push(format!("{input:?} (base {base:?}): {msg}")),
        }
    }

    println!(
        "WPT urltestdata: {passed}/{total} passed, {} skipped",
        skipped.len()
    );
    for s in &skipped {
        println!("  skipped {s}");
    }
    for f in &failures {
        println!("  FAILED {f}");
    }
    for u in &unexpected_passes {
        println!("  unexpectedly passed (remove from SKIP): {u}");
    }
    assert!(
        failures.is_empty() && unexpected_passes.is_empty(),
        "{} failures, {} unexpected passes (run with --nocapture for details)",
        failures.len(),
        unexpected_passes.len()
    );
    assert_eq!(passed + skipped.len(), total);
}

#[test]
fn wpt_toascii() {
    let text = include_str!("data/toascii.json");
    let Json::Array(items) = parse_json(text) else {
        panic!("toascii.json is not an array");
    };

    let mut total = 0;
    let mut passed = 0;
    let mut skipped = Vec::new();
    let mut failures = Vec::new();
    let mut unexpected_passes = Vec::new();

    for item in &items {
        let Json::Object(case) = item else {
            continue; // comment strings
        };
        total += 1;
        let input = get(case, "input").expect("case without input");
        let expected = get(case, "output"); // None means failure
        let actual = Url::parse(&format!("https://{input}/x"))
            .ok()
            .map(|u| u.host_str().unwrap_or("").to_owned());
        let outcome = if actual.as_deref() == expected {
            Ok(())
        } else {
            Err(format!("expected {expected:?}, got {actual:?}"))
        };
        let skip = SKIP_TOASCII.iter().find(|(i, _)| *i == input);
        let shown: String = input
            .chars()
            .map(|c| {
                if c.is_ascii() {
                    c.to_string()
                } else {
                    c.escape_unicode().to_string()
                }
            })
            .collect();
        match (outcome, skip) {
            (Ok(()), None) => passed += 1,
            (Ok(()), Some(_)) => {
                passed += 1;
                unexpected_passes.push(shown);
            }
            (Err(msg), Some((_, reason))) => skipped.push(format!("{shown}: {reason}: {msg}")),
            (Err(msg), None) => failures.push(format!("{shown}: {msg}")),
        }
    }

    println!(
        "WPT toascii: {passed}/{total} passed, {} skipped",
        skipped.len()
    );
    for s in &skipped {
        println!("  skipped {s}");
    }
    for f in &failures {
        println!("  FAILED {f}");
    }
    for u in &unexpected_passes {
        println!("  unexpectedly passed (remove from SKIP_TOASCII): {u}");
    }
    assert!(
        failures.is_empty() && unexpected_passes.is_empty(),
        "{} failures, {} unexpected passes (run with --nocapture for details)",
        failures.len(),
        unexpected_passes.len()
    );
    assert_eq!(passed + skipped.len(), total);
}
