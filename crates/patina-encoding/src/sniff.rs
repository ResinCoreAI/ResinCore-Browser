//! HTML Standard encoding sniffing (§13.2.3.1–§13.2.3.3) with the order fixed by
//! `docs/design/phase-1.md` §5.3.

use crate::{
    BIG5, EUC_KR, Encoding, GB18030, ISO_8859_2, ISO_8859_7, SHIFT_JIS, UTF_8, UTF_16BE, UTF_16LE,
    WINDOWS_874, WINDOWS_1250, WINDOWS_1251, WINDOWS_1252, WINDOWS_1254, WINDOWS_1255,
    WINDOWS_1256, WINDOWS_1257, WINDOWS_1258, X_USER_DEFINED, is_ascii_ws,
};

/// How sure the sniffer is (HTML Standard "confidence").
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Confidence {
    /// The encoding must not change while parsing.
    Certain,
    /// A later `<meta>` may change the encoding.
    Tentative,
}

/// Which step of [`sniff`] decided the encoding.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    /// The user's override (`--charset`).
    Override,
    /// A byte order mark.
    Bom,
    /// The transport layer (HTTP `Content-Type` charset).
    Transport,
    /// `<meta>` found by [`prescan_meta`].
    MetaPrescan,
    /// The whole input is valid UTF-8 with at least one non-ASCII byte.
    Utf8Heuristic,
    /// The top-level domain of the host ([`default_for_tld`]).
    TldDefault,
    /// The user's locale ([`default_for_locale`]).
    LocaleDefault,
    /// Nothing else applied: windows-1252.
    Fallback,
}

/// Input of [`sniff`].
#[derive(Clone, Copy, Debug, Default)]
pub struct SniffInput<'a> {
    /// The document, or as much of it as is available. The prescan reads at most the first
    /// 1024 bytes; the UTF-8 heuristic reads all of them.
    pub bytes: &'a [u8],
    /// User override label (`--charset`).
    pub override_label: Option<&'a [u8]>,
    /// Charset label from the transport layer (`Content-Type`).
    pub transport_label: Option<&'a [u8]>,
    /// ASCII host of the document URL, used for the TLD default.
    pub host: Option<&'a str>,
    /// BCP 47 language tag such as `"th"` or `"th-TH"` (POSIX forms like `th_TH.UTF-8` are
    /// accepted too).
    pub locale: Option<&'a str>,
}

/// Result of [`sniff`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Sniffed {
    /// The encoding to decode with (may lack a decoder: check [`Encoding::has_decoder`]).
    pub encoding: &'static Encoding,
    /// Whether a later `<meta>` may still change it.
    pub confidence: Confidence,
    /// Which step decided.
    pub source: Source,
}

/// How many bytes [`prescan_meta`] looks at.
pub const PRESCAN_LIMIT: usize = 1024;

/// Run the encoding sniffing algorithm. Steps, first match wins:
/// 1. BOM (certain), 2. override label (certain), 3. transport label (certain),
/// 4. `<meta>` prescan of the first 1024 bytes, 5. UTF-8 heuristic, 6. TLD default,
/// 7. locale default, 8. windows-1252 (steps 4–8 tentative).
///
/// Unknown override or transport labels are ignored.
pub fn sniff(input: &SniffInput<'_>) -> Sniffed {
    let found = |encoding, confidence, source| Sniffed {
        encoding,
        confidence,
        source,
    };
    if let Some((e, _)) = Encoding::for_bom(input.bytes) {
        return found(e, Confidence::Certain, Source::Bom);
    }
    if let Some(e) = input.override_label.and_then(Encoding::for_label) {
        return found(e, Confidence::Certain, Source::Override);
    }
    if let Some(e) = input.transport_label.and_then(Encoding::for_label) {
        return found(e, Confidence::Certain, Source::Transport);
    }
    if let Some(e) = prescan_meta(input.bytes) {
        return found(e, Confidence::Tentative, Source::MetaPrescan);
    }
    if !input.bytes.is_ascii() && std::str::from_utf8(input.bytes).is_ok() {
        return found(&UTF_8, Confidence::Tentative, Source::Utf8Heuristic);
    }
    if let Some(e) = input.host.and_then(default_for_tld) {
        return found(e, Confidence::Tentative, Source::TldDefault);
    }
    if let Some(e) = input.locale.and_then(default_for_locale) {
        return found(e, Confidence::Tentative, Source::LocaleDefault);
    }
    found(&WINDOWS_1252, Confidence::Tentative, Source::Fallback)
}

/// Default encoding for the top-level domain of an ASCII `host` (case-insensitive, a trailing
/// dot is ignored). Phase 1 knows only Thai: `.th` and `.xn--o3cw4h` (`.ไทย`) → windows-874.
pub fn default_for_tld(host: &str) -> Option<&'static Encoding> {
    let host = host.strip_suffix('.').unwrap_or(host);
    let tld = host.rsplit('.').next().unwrap_or(host);
    if tld.eq_ignore_ascii_case("th") || tld.eq_ignore_ascii_case("xn--o3cw4h") {
        Some(&WINDOWS_874)
    } else {
        None
    }
}

/// Default encoding for a locale, from the HTML Standard's table of suggested defaults
/// (§13.2.3.3; the Encoding Standard defers to it). `th` → windows-874. Languages that the
/// table maps to windows-1252 ("all other locales") return `None`.
///
/// Accepts BCP 47 tags (`th-TH`, `zh-Hant-TW`) and POSIX locale names (`th_TH.UTF-8`).
pub fn default_for_locale(locale: &str) -> Option<&'static Encoding> {
    let mut parts = locale
        .split(['-', '_', '.', '@'])
        .map(|p| p.trim().to_ascii_lowercase());
    let lang = parts.next()?;
    let e: &'static Encoding = match lang.as_str() {
        "ar" | "fa" => &WINDOWS_1256,
        "az" | "ku" | "tr" => &WINDOWS_1254,
        "ba" | "be" | "bg" | "kk" | "ky" | "mk" | "ru" | "sah" | "sr" | "tg" | "tt" | "uk" => {
            &WINDOWS_1251
        }
        "cs" | "hr" | "sk" => &WINDOWS_1250,
        "el" => &ISO_8859_7,
        "et" | "lt" | "lv" => &WINDOWS_1257,
        "he" | "iw" => &WINDOWS_1255,
        "hu" | "pl" | "sl" => &ISO_8859_2,
        "ja" => &SHIFT_JIS,
        "ko" => &EUC_KR,
        "th" => &WINDOWS_874,
        "vi" => &WINDOWS_1258,
        "zh" => {
            // zh-Hant, zh-TW, zh-HK, zh-MO → Big5; anything else (zh-CN, zh-Hans, zh) → gb18030.
            if parts.any(|p| matches!(p.as_str(), "hant" | "tw" | "hk" | "mo")) {
                &BIG5
            } else {
                &GB18030
            }
        }
        _ => return None,
    };
    Some(e)
}

/// HTML Standard "prescan a byte stream to determine its encoding" over at most the first
/// [`PRESCAN_LIMIT`] (1024) bytes of `head`. Reaching the end of those bytes in the middle of
/// a construct is failure (`None`). Linear in the input; always terminates.
pub fn prescan_meta(head: &[u8]) -> Option<&'static Encoding> {
    let input = head.get(..PRESCAN_LIMIT).unwrap_or(head);
    Prescan { input, pos: 0 }.run()
}

/// The prescan's attribute: lowercased name and value bytes.
struct Attr {
    name: Vec<u8>,
    value: Vec<u8>,
}

struct Prescan<'a> {
    input: &'a [u8],
    pos: usize,
}

fn is_space(b: u8) -> bool {
    matches!(b, 0x09 | 0x0A | 0x0C | 0x0D | 0x20)
}

impl Prescan<'_> {
    fn at(&self, offset: usize) -> Option<u8> {
        self.input.get(self.pos.checked_add(offset)?).copied()
    }

    fn starts_with_ci(&self, lit: &[u8]) -> bool {
        self.input
            .get(self.pos..)
            .and_then(|rest| rest.get(..lit.len()))
            .is_some_and(|s| s.eq_ignore_ascii_case(lit))
    }

    /// Move to the first index ≥ `from` whose byte satisfies `pred`; `None` at end of input.
    fn seek(&mut self, from: usize, pred: impl Fn(u8) -> bool) -> Option<()> {
        let rest = self.input.get(from..)?;
        let i = rest.iter().position(|&b| pred(b))?;
        self.pos = from + i;
        Some(())
    }

    fn run(&mut self) -> Option<&'static Encoding> {
        // Prescan for UTF-16 XML declarations ("<?x" in UTF-16LE / UTF-16BE).
        if self
            .input
            .starts_with(&[0x3C, 0x00, 0x3F, 0x00, 0x78, 0x00])
        {
            return Some(&UTF_16LE);
        }
        if self
            .input
            .starts_with(&[0x00, 0x3C, 0x00, 0x3F, 0x00, 0x78])
        {
            return Some(&UTF_16BE);
        }
        while self.pos < self.input.len() {
            if self.starts_with_ci(b"<!--") {
                // The '>' must end a "-->"; the dashes may be those of "<!--".
                let start = self.pos + 4;
                let rest = self.input.get(start..)?;
                let i = rest.iter().enumerate().position(|(i, &b)| {
                    b == b'>' && self.input.get(start + i - 2..start + i) == Some(b"--")
                })?;
                self.pos = start + i;
            } else if self.starts_with_ci(b"<meta")
                && self.at(5).is_some_and(|b| is_space(b) || b == b'/')
            {
                self.pos += 5;
                if let Some(e) = self.meta()? {
                    return Some(e);
                }
            } else if self.at(0) == Some(b'<')
                && (self.at(1).is_some_and(|b| b.is_ascii_alphabetic())
                    || (self.at(1) == Some(b'/')
                        && self.at(2).is_some_and(|b| b.is_ascii_alphabetic())))
            {
                self.seek(self.pos, |b| is_space(b) || b == b'>')?;
                while self.attribute()?.is_some() {}
            } else if self.at(0) == Some(b'<') && matches!(self.at(1), Some(b'!' | b'/' | b'?')) {
                self.seek(self.pos + 2, |b| b == b'>')?;
            }
            // "Next byte".
            self.pos += 1;
        }
        None
    }

    /// The `<meta` branch. Outer `None` = end of input; inner `None` = keep scanning.
    fn meta(&mut self) -> Option<Option<&'static Encoding>> {
        let mut seen: Vec<Vec<u8>> = Vec::new();
        let mut got_pragma = false;
        let mut need_pragma: Option<bool> = None;
        // Outer None: charset still null; inner None: "failure".
        let mut charset: Option<Option<&'static Encoding>> = None;
        while let Some(attr) = self.attribute()? {
            if seen.contains(&attr.name) {
                continue;
            }
            match attr.name.as_slice() {
                b"http-equiv" => {
                    if attr.value == b"content-type" {
                        got_pragma = true;
                    }
                }
                b"content" => {
                    if let Some(e) = extract_from_content(&attr.value) {
                        if charset.is_none() {
                            charset = Some(Some(e));
                            need_pragma = Some(true);
                        }
                    }
                }
                b"charset" => {
                    charset = Some(Encoding::for_label(&attr.value));
                    need_pragma = Some(false);
                }
                _ => {}
            }
            seen.push(attr.name);
        }
        let Some(need_pragma) = need_pragma else {
            return Some(None);
        };
        if need_pragma && !got_pragma {
            return Some(None);
        }
        let Some(Some(mut e)) = charset else {
            return Some(None);
        };
        if e == &UTF_16LE || e == &UTF_16BE {
            e = &UTF_8;
        }
        if e == &X_USER_DEFINED {
            e = &WINDOWS_1252;
        }
        Some(Some(e))
    }

    /// "Get an attribute". Outer `None` = end of input; inner `None` = no attribute.
    fn attribute(&mut self) -> Option<Option<Attr>> {
        // Skip whitespace and '/'.
        self.seek(self.pos, |b| !is_space(b) && b != b'/')?;
        if self.at(0)? == b'>' {
            return Some(None);
        }
        let mut attr = Attr {
            name: Vec::new(),
            value: Vec::new(),
        };
        // Name.
        loop {
            let b = self.at(0)?;
            match b {
                b'=' if !attr.name.is_empty() => {
                    self.pos += 1;
                    return self.attribute_value(attr);
                }
                _ if is_space(b) => break,
                b'/' | b'>' => return Some(Some(attr)),
                _ => attr.name.push(b.to_ascii_lowercase()),
            }
            self.pos += 1;
        }
        // Spaces after the name.
        self.seek(self.pos, |b| !is_space(b))?;
        if self.at(0)? != b'=' {
            return Some(Some(attr));
        }
        self.pos += 1;
        self.attribute_value(attr)
    }

    fn attribute_value(&mut self, mut attr: Attr) -> Option<Option<Attr>> {
        self.seek(self.pos, |b| !is_space(b))?;
        let b = self.at(0)?;
        match b {
            b'"' | b'\'' => {
                self.pos += 1;
                loop {
                    let c = self.at(0)?;
                    self.pos += 1;
                    if c == b {
                        return Some(Some(attr));
                    }
                    attr.value.push(c.to_ascii_lowercase());
                }
            }
            b'>' => return Some(Some(attr)),
            _ => {
                attr.value.push(b.to_ascii_lowercase());
                self.pos += 1;
            }
        }
        loop {
            let c = self.at(0)?;
            if is_space(c) || c == b'>' {
                return Some(Some(attr));
            }
            attr.value.push(c.to_ascii_lowercase());
            self.pos += 1;
        }
    }
}

/// HTML Standard "algorithm for extracting a character encoding from a meta element", applied
/// to an already lowercased `content` value.
fn extract_from_content(s: &[u8]) -> Option<&'static Encoding> {
    let mut pos = 0;
    loop {
        // Find "charset" (case-insensitively; `s` is already lowercase for ASCII).
        let rest = s.get(pos..)?;
        let i = rest
            .windows(7)
            .position(|w| w.eq_ignore_ascii_case(b"charset"))?;
        pos += i + 7;
        while s.get(pos).is_some_and(|&b| is_ascii_ws(b)) {
            pos += 1;
        }
        if s.get(pos) != Some(&b'=') {
            // Move to just before the next character and loop.
            continue;
        }
        pos += 1;
        while s.get(pos).is_some_and(|&b| is_ascii_ws(b)) {
            pos += 1;
        }
        let q = *s.get(pos)?;
        if q == b'"' || q == b'\'' {
            let after = s.get(pos + 1..)?;
            let end = after.iter().position(|&b| b == q)?;
            return Encoding::for_label(after.get(..end)?);
        }
        let after = s.get(pos..)?;
        let end = after
            .iter()
            .position(|&b| is_ascii_ws(b) || b == b';')
            .unwrap_or(after.len());
        return Encoding::for_label(after.get(..end)?);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_extraction() {
        assert_eq!(
            extract_from_content(b"text/html; charset=tis-620"),
            Some(&WINDOWS_874)
        );
        assert_eq!(
            extract_from_content(b"text/html; charset = \"utf-8\" x"),
            Some(&UTF_8)
        );
        assert_eq!(extract_from_content(b"charset='koi8-r"), None);
        assert_eq!(extract_from_content(b"charsetcharset=utf-8"), Some(&UTF_8));
        assert_eq!(extract_from_content(b"charset"), None);
        assert_eq!(extract_from_content(b"charset="), None);
        assert_eq!(extract_from_content(b"charset=bogus"), None);
    }

    #[test]
    fn locale_table() {
        assert_eq!(default_for_locale("th"), Some(&WINDOWS_874));
        assert_eq!(default_for_locale("th-TH"), Some(&WINDOWS_874));
        assert_eq!(default_for_locale("TH_th.UTF-8"), Some(&WINDOWS_874));
        assert_eq!(default_for_locale("ru"), Some(&WINDOWS_1251));
        assert_eq!(default_for_locale("zh-TW"), Some(&BIG5));
        assert_eq!(default_for_locale("zh-Hant"), Some(&BIG5));
        assert_eq!(default_for_locale("zh-CN"), Some(&GB18030));
        assert_eq!(default_for_locale("en-US"), None);
        assert_eq!(default_for_locale(""), None);
        assert_eq!(default_for_locale("C"), None);
    }

    #[test]
    fn tld_table() {
        assert_eq!(default_for_tld("www.example.th"), Some(&WINDOWS_874));
        assert_eq!(default_for_tld("EXAMPLE.CO.TH."), Some(&WINDOWS_874));
        assert_eq!(
            default_for_tld("xn--12c1fe0br.xn--o3cw4h"),
            Some(&WINDOWS_874)
        );
        assert_eq!(default_for_tld("th.example.com"), None);
        assert_eq!(default_for_tld("example.com"), None);
        assert_eq!(default_for_tld(""), None);
        assert_eq!(default_for_tld("[::1]"), None);
    }
}
