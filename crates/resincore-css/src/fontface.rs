//! `@font-face` rules (CSS Fonts 4 §4): the descriptors the page's font loader needs.
//!
//! Parsed: `font-family`, `src` (`url()` with optional `format()`/`tech()`, `local()`),
//! `font-weight` (one value or a range), `font-style` (`normal`, `italic`, `oblique` with an
//! optional angle range), `unicode-range` and `font-display`. Other descriptors
//! (`font-stretch`, `size-adjust`, the metric overrides, `font-feature-settings`, …) are
//! ignored. A rule without a usable `font-family` or `src` is dropped, as CSS requires.
//!
//! Nothing here loads or matches fonts: `resincore-render` resolves the URLs against the style
//! sheet's address, fetches them through the page's resource loader and registers the faces in
//! its `resincore_text::FontSet`.

use crate::syntax::{self, BlockKind, Item, Node, Token};

/// Most `@font-face` rules kept per style sheet.
pub const MAX_FONT_FACES: usize = 1024;
/// Most `src` entries kept per rule.
const MAX_SOURCES: usize = 16;
/// Most `unicode-range` ranges kept per rule.
const MAX_RANGES: usize = 256;
/// Longest URL or family name kept (bytes).
const MAX_STR: usize = 8192;

/// `font-style` descriptor of a face.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum FontFaceStyle {
    /// `normal` (the initial value).
    #[default]
    Normal,
    /// `italic`.
    Italic,
    /// `oblique` (any angle).
    Oblique,
}

/// `font-display` descriptor (CSS Fonts 4 §4.9).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum FontDisplay {
    /// `auto` (the initial value; treated like `swap` by ResinCore).
    #[default]
    Auto,
    /// `block`.
    Block,
    /// `swap`.
    Swap,
    /// `fallback`.
    Fallback,
    /// `optional`.
    Optional,
}

/// One entry of the `src` descriptor.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum FontFaceSource {
    /// `url(...)`, as written (unresolved), with the `format()` hint lowercased if given.
    Url {
        /// The URL as written in the style sheet.
        url: Box<str>,
        /// `format()` value, lowercased (`"woff2"`, `"truetype"`, …).
        format: Option<Box<str>>,
    },
    /// `local(...)`: a font installed on the system, by full name.
    Local(Box<str>),
}

/// A parsed `@font-face` rule.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FontFaceRule {
    /// The family name the face is registered under (as written, quotes removed).
    pub family: Box<str>,
    /// The `src` list in order of preference.
    pub sources: Vec<FontFaceSource>,
    /// `font-weight` range (`min <= max`, both in 1..=1000). Default `400 400`.
    pub weight: (u16, u16),
    /// `font-style`.
    pub style: FontFaceStyle,
    /// `unicode-range` as inclusive code point ranges; empty means every code point.
    pub unicode_range: Vec<(u32, u32)>,
    /// `font-display`.
    pub display: FontDisplay,
}

impl FontFaceRule {
    /// Whether code point `cp` is in the face's `unicode-range`.
    pub fn covers(&self, cp: u32) -> bool {
        self.unicode_range.is_empty() || self.unicode_range.iter().any(|&(a, b)| a <= cp && cp <= b)
    }

    /// Whether a source in `format` (lowercased) can be used: no hint, or a format ResinCore
    /// decodes (`woff2`, `woff`, `truetype`, `opentype`, and their `-variations` forms).
    pub fn format_supported(format: Option<&str>) -> bool {
        match format {
            None => true,
            Some(f) => matches!(
                f,
                "woff2"
                    | "woff"
                    | "truetype"
                    | "opentype"
                    | "woff2-variations"
                    | "woff-variations"
                    | "truetype-variations"
                    | "opentype-variations"
            ),
        }
    }
}

/// Parses the block of an `@font-face` rule (`items[block]` is the `{}` block; `src` is the
/// preprocessed style sheet text the items came from).
pub(crate) fn parse_font_face(items: &[Item], src: &str, block: usize) -> Option<FontFaceRule> {
    let (bs, be) = syntax::block_contents(items, block);
    let mut family = None;
    let mut sources = None;
    let mut rule = FontFaceRule {
        family: Box::from(""),
        sources: Vec::new(),
        weight: (400, 400),
        style: FontFaceStyle::Normal,
        unicode_range: Vec::new(),
        display: FontDisplay::Auto,
    };
    for node in syntax::declaration_list(items, bs, be) {
        let Node::Declaration { name, value, .. } = node else {
            continue;
        };
        let (s, e) = (value.0 as usize, value.1 as usize);
        let vals = values(items, s, e);
        match name.to_ascii_lowercase().as_str() {
            "font-family" => {
                if let Some(f) = family_name(items, &vals) {
                    family = Some(f);
                }
            }
            "src" => {
                if let Some(list) = src_list(items, s, e) {
                    sources = Some(list);
                }
            }
            "font-weight" => {
                if let Some(w) = weight(items, &vals) {
                    rule.weight = w;
                }
            }
            "font-style" => {
                if let Some(st) = style(items, &vals) {
                    rule.style = st;
                }
            }
            "unicode-range" => {
                if let Some(r) = unicode_range(items, src, s, e) {
                    rule.unicode_range = r;
                }
            }
            "font-display" => {
                if let [i] = vals[..] {
                    if let Some(d) = ident(items, i).and_then(display) {
                        rule.display = d;
                    }
                }
            }
            _ => {}
        }
    }
    rule.family = family?;
    rule.sources = sources?;
    Some(rule)
}

/// Sibling indices of a value, without whitespace.
fn values(items: &[Item], s: usize, e: usize) -> Vec<usize> {
    syntax::siblings(items, s, e)
        .filter(|&i| !items[i].is_ws())
        .collect()
}

fn ident(items: &[Item], i: usize) -> Option<&str> {
    match items.get(i)? {
        Item::Token(Token::Ident(s)) => Some(s),
        _ => None,
    }
}

fn number(items: &[Item], i: usize) -> Option<f64> {
    match items.get(i)? {
        Item::Token(Token::Number(n)) => Some(n.value),
        _ => None,
    }
}

fn bounded(s: &str) -> Option<Box<str>> {
    (s.len() <= MAX_STR).then(|| Box::from(s))
}

/// `<string>` or a run of identifiers joined by single spaces.
fn family_name(items: &[Item], vals: &[usize]) -> Option<Box<str>> {
    if let [i] = vals[..] {
        if let Some(Item::Token(Token::String(s))) = items.get(i) {
            let t = s.trim();
            return (!t.is_empty()).then(|| bounded(t)).flatten();
        }
    }
    let mut out = String::new();
    for &i in vals {
        let id = ident(items, i)?;
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(id);
    }
    // A single CSS-wide or generic keyword is not a family name.
    let lower = out.to_ascii_lowercase();
    if out.is_empty()
        || matches!(
            lower.as_str(),
            "inherit"
                | "initial"
                | "unset"
                | "revert"
                | "default"
                | "serif"
                | "sans-serif"
                | "monospace"
                | "cursive"
                | "fantasy"
                | "system-ui"
        )
    {
        return None;
    }
    bounded(&out)
}

/// The `src` list: comma-separated entries; invalid entries are skipped (CSS Fonts 4 parses
/// `src` forgivingly). `None` when no entry is usable.
fn src_list(items: &[Item], s: usize, e: usize) -> Option<Vec<FontFaceSource>> {
    let mut out = Vec::new();
    let mut entry: Vec<usize> = Vec::new();
    let flush = |entry: &mut Vec<usize>, out: &mut Vec<FontFaceSource>| {
        if let Some(src) = src_entry(items, entry) {
            if out.len() < MAX_SOURCES {
                out.push(src);
            }
        }
        entry.clear();
    };
    for i in syntax::siblings(items, s, e) {
        match &items[i] {
            Item::Token(Token::Whitespace) => {}
            Item::Token(Token::Comma) => flush(&mut entry, &mut out),
            _ => entry.push(i),
        }
    }
    flush(&mut entry, &mut out);
    (!out.is_empty()).then_some(out)
}

/// The first string or the joined identifiers inside function block `i`.
fn function_arg(items: &[Item], i: usize) -> Option<String> {
    let (s, e) = syntax::block_contents(items, i);
    let vals = values(items, s, e);
    if let [j] = vals[..] {
        if let Some(Item::Token(Token::String(t))) = items.get(j) {
            return Some(t.to_string());
        }
    }
    let mut out = String::new();
    for j in vals {
        let id = ident(items, j)?;
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(id);
    }
    (!out.is_empty()).then_some(out)
}

fn src_entry(items: &[Item], entry: &[usize]) -> Option<FontFaceSource> {
    let (&first, rest) = entry.split_first()?;
    let func = |i: usize| match items.get(i) {
        Some(Item::Block {
            kind: BlockKind::Function(name),
            ..
        }) => Some(name.to_ascii_lowercase()),
        _ => None,
    };
    let url = match items.get(first)? {
        Item::Token(Token::Url(u)) => u.to_string(),
        Item::Block {
            kind: BlockKind::Function(name),
            ..
        } if name.eq_ignore_ascii_case("url") || name.eq_ignore_ascii_case("src") => {
            let (s, e) = syntax::block_contents(items, first);
            let vals = values(items, s, e);
            match vals[..] {
                [j] => match items.get(j)? {
                    Item::Token(Token::String(u)) => u.to_string(),
                    _ => return None,
                },
                _ => return None,
            }
        }
        Item::Block {
            kind: BlockKind::Function(name),
            ..
        } if name.eq_ignore_ascii_case("local") => {
            if !rest.is_empty() {
                return None;
            }
            return function_arg(items, first)
                .and_then(|n| bounded(n.trim()))
                .map(FontFaceSource::Local);
        }
        _ => return None,
    };
    let mut format = None;
    for &i in rest {
        match func(i).as_deref() {
            Some("format") => {
                let f = function_arg(items, i)?.trim().to_ascii_lowercase();
                format = Some(Box::from(f.as_str()));
            }
            // `tech()` names font technologies (color fonts, variations, …); the face is still
            // tried, and an unsupported table is ignored or rejected when it is parsed.
            Some("tech") => {}
            _ => return None,
        }
    }
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    Some(FontFaceSource::Url {
        url: bounded(url)?,
        format,
    })
}

fn weight_value(items: &[Item], i: usize) -> Option<u16> {
    if let Some(id) = ident(items, i) {
        return match id.to_ascii_lowercase().as_str() {
            "normal" => Some(400),
            "bold" => Some(700),
            _ => None,
        };
    }
    let v = number(items, i)?;
    (1.0..=1000.0).contains(&v).then(|| v.round() as u16)
}

fn weight(items: &[Item], vals: &[usize]) -> Option<(u16, u16)> {
    match vals {
        [i] if ident(items, *i).is_some_and(|s| s.eq_ignore_ascii_case("auto")) => Some((1, 1000)),
        [i] => weight_value(items, *i).map(|w| (w, w)),
        [a, b] => {
            let (a, b) = (weight_value(items, *a)?, weight_value(items, *b)?);
            Some((a.min(b), a.max(b)))
        }
        _ => None,
    }
}

fn style(items: &[Item], vals: &[usize]) -> Option<FontFaceStyle> {
    let first = ident(items, *vals.first()?)?.to_ascii_lowercase();
    match (first.as_str(), vals.len()) {
        ("normal", 1) => Some(FontFaceStyle::Normal),
        ("italic", 1) => Some(FontFaceStyle::Italic),
        ("oblique", 1..=3) => Some(FontFaceStyle::Oblique),
        ("auto", 1) => Some(FontFaceStyle::Normal),
        _ => None,
    }
}

fn display(s: &str) -> Option<FontDisplay> {
    Some(match s.to_ascii_lowercase().as_str() {
        "auto" => FontDisplay::Auto,
        "block" => FontDisplay::Block,
        "swap" => FontDisplay::Swap,
        "fallback" => FontDisplay::Fallback,
        "optional" => FontDisplay::Optional,
        _ => return None,
    })
}

/// `unicode-range`. The style sheet tokenizer runs without `<unicode-range-token>` (browsers
/// do), so `U+0-7F` arrives as an identifier, numbers and dimensions: the source text of the
/// tokens is put back together and parsed as `<urange>#`.
fn unicode_range(items: &[Item], src: &str, s: usize, e: usize) -> Option<Vec<(u32, u32)>> {
    let mut text = String::new();
    for i in syntax::siblings(items, s, e) {
        match &items[i] {
            Item::Token(Token::Ident(t)) => text.push_str(t),
            Item::Token(Token::Number(n)) | Item::Token(Token::Percentage(n)) => {
                text.push_str(src.get(n.repr.0 as usize..n.repr.1 as usize)?);
            }
            Item::Token(Token::Dimension(n, unit)) => {
                text.push_str(src.get(n.repr.0 as usize..n.repr.1 as usize)?);
                text.push_str(unit);
            }
            Item::Token(Token::Delim(c)) => text.push(*c),
            Item::Token(Token::Comma) => text.push(','),
            Item::Token(Token::Whitespace) => {}
            _ => return None,
        }
        if text.len() > 64 * 1024 {
            return None;
        }
    }
    let mut out = Vec::new();
    for part in text.split(',') {
        let r = urange(part.trim())?;
        if out.len() < MAX_RANGES {
            out.push(r);
        }
    }
    (!out.is_empty()).then_some(out)
}

/// One `<urange>`: `U+hex`, `U+hex-hex` or `U+hex??` (1–6 hex digits / wildcards).
fn urange(s: &str) -> Option<(u32, u32)> {
    let rest = s.strip_prefix("U+").or_else(|| s.strip_prefix("u+"))?;
    let hex = |t: &str| -> Option<u32> {
        if t.is_empty() || t.len() > 6 || !t.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(t, 16).ok()
    };
    let (a, b) = if let Some((a, b)) = rest.split_once('-') {
        (hex(a)?, hex(b)?)
    } else if rest.contains('?') {
        let digits = rest.trim_end_matches('?');
        let q = rest.len() - digits.len();
        if rest.len() > 6 || digits.contains('?') {
            return None;
        }
        let lo = if digits.is_empty() { 0 } else { hex(digits)? } << (4 * q);
        (lo, lo | ((1u32 << (4 * q)) - 1))
    } else {
        let v = hex(rest)?;
        (v, v)
    };
    (a <= b && a <= 0x10FFFF).then_some((a, b.min(0x10FFFF)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CssLimits, Origin, parse_stylesheet};

    fn faces(css: &str) -> Vec<FontFaceRule> {
        parse_stylesheet(css, Origin::Author, &CssLimits::default())
            .0
            .font_faces()
            .to_vec()
    }

    #[test]
    fn google_fonts_rule() {
        let f = faces(
            "/* latin */\n@font-face {\n  font-family: 'Lexend Zetta';\n  font-style: normal;\n  \
             font-weight: 500;\n  font-display: swap;\n  src: url(https://fonts.gstatic.com/s/lz.woff2) \
             format('woff2');\n  unicode-range: U+0000-00FF, U+0131, U+0152-0153, U+1E00-1E9F, \
             U+20AC, U+2000-206F, U+4??;\n}\np{color:red}",
        );
        assert_eq!(f.len(), 1);
        let r = &f[0];
        assert_eq!(&*r.family, "Lexend Zetta");
        assert_eq!(r.weight, (500, 500));
        assert_eq!(r.display, FontDisplay::Swap);
        assert_eq!(
            r.sources,
            [FontFaceSource::Url {
                url: "https://fonts.gstatic.com/s/lz.woff2".into(),
                format: Some("woff2".into())
            }]
        );
        assert_eq!(
            r.unicode_range,
            [
                (0, 0xFF),
                (0x131, 0x131),
                (0x152, 0x153),
                (0x1E00, 0x1E9F),
                (0x20AC, 0x20AC),
                (0x2000, 0x206F),
                (0x400, 0x4FF)
            ]
        );
        assert!(r.covers('A' as u32) && !r.covers(0x0E01));
    }

    #[test]
    fn next_font_rules() {
        let f = faces(
            "@font-face{font-family:martian;src:url(../media/m.woff2)format(\"woff2\");\
             font-display:swap;font-weight:100 800}\
             @font-face{font-family:martian Fallback;src:local(Arial);size-adjust:153.41%}\
             @font-face{font-family:IBM Plex Sans Thai;src:url(a.woff2)format(\"woff2\");\
             font-weight:600 700;unicode-range:U+E01-E5B,U+200C-200D,U+25CC}",
        );
        assert_eq!(f.len(), 3);
        assert_eq!(&*f[0].family, "martian");
        assert_eq!(f[0].weight, (100, 800));
        assert_eq!(&*f[1].family, "martian Fallback");
        assert_eq!(f[1].sources, [FontFaceSource::Local("Arial".into())]);
        assert_eq!(&*f[2].family, "IBM Plex Sans Thai");
        assert_eq!(
            f[2].unicode_range,
            [(0xE01, 0xE5B), (0x200C, 0x200D), (0x25CC, 0x25CC)]
        );
    }

    #[test]
    fn descriptors_and_errors() {
        let f = faces(
            "@font-face{font-family:A;src:url('x.woff') format(woff), url(y.ttf) format('truetype'),\
             bogus(1), url(z.svg) format('svg');font-weight:bold;font-style:italic}\
             @font-face{src:url(no-family.woff2)}\
             @font-face{font-family:serif;src:url(generic.woff2)}\
             @font-face{font-family:'B';font-weight:900 300;font-style:oblique 10deg 20deg;\
             src:url(\"b.woff2\") tech(variations) format(woff2)}",
        );
        assert_eq!(f.len(), 2);
        assert_eq!(f[0].weight, (700, 700));
        assert_eq!(f[0].style, FontFaceStyle::Italic);
        assert_eq!(f[0].sources.len(), 3);
        assert!(FontFaceRule::format_supported(Some("woff")));
        assert!(!FontFaceRule::format_supported(Some("svg")));
        assert_eq!(f[1].weight, (300, 900));
        assert_eq!(f[1].style, FontFaceStyle::Oblique);
        assert_eq!(
            f[1].sources,
            [FontFaceSource::Url {
                url: "b.woff2".into(),
                format: Some("woff2".into())
            }]
        );
    }

    #[test]
    fn urange_forms() {
        assert_eq!(urange("U+26"), Some((0x26, 0x26)));
        assert_eq!(urange("u+0-7F"), Some((0, 0x7F)));
        assert_eq!(urange("U+0025-00FF"), Some((0x25, 0xFF)));
        assert_eq!(urange("U+4??"), Some((0x400, 0x4FF)));
        assert_eq!(urange("U+??????"), Some((0, 0x10FFFF)));
        assert_eq!(urange("U+FF-00"), None);
        assert_eq!(urange("U+1234567"), None);
        assert_eq!(urange("U+4?4"), None);
    }
}
