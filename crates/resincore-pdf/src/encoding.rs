//! Simple-font encodings (ISO 32000-1 §9.6.6, Annex D), glyph names and `ToUnicode` CMaps
//! (§9.10.3).

use std::collections::HashMap;

use crate::encoding_data::{MAC_ROMAN, NAMES, STANDARD, WIN_ANSI};
use crate::object::{Lexer, Object, Token};

/// A base encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    /// `StandardEncoding`.
    Standard,
    /// `WinAnsiEncoding`.
    WinAnsi,
    /// `MacRomanEncoding`.
    MacRoman,
}

fn table(b: Base) -> &'static [u16; 256] {
    match b {
        Base::Standard => &STANDARD,
        Base::WinAnsi => &WIN_ANSI,
        Base::MacRoman => &MAC_ROMAN,
    }
}

/// The glyph name of `code` in `base`.
pub fn base_name(base: Base, code: u8) -> Option<&'static str> {
    let i = table(base)[usize::from(code)];
    (i > 0).then(|| NAMES[usize::from(i) - 1].0)
}

/// The glyph name of `code` in StandardEncoding.
pub fn standard_name(code: u8) -> Option<&'static str> {
    base_name(Base::Standard, code)
}

/// The Unicode value of a glyph name: the Latin names, `uniXXXX`, `uXXXX[XX]`, and names
/// with a suffix (`a.sc`, `f_i` takes its first part).
pub fn name_to_unicode(name: &str) -> Option<char> {
    let base = name.split('.').next().unwrap_or(name);
    if let Ok(i) = NAMES.binary_search_by(|(n, _)| (*n).cmp(base)) {
        return char::from_u32(u32::from(NAMES[i].1));
    }
    let hex = |s: &str| u32::from_str_radix(s, 16).ok().and_then(char::from_u32);
    if let Some(h) = base.strip_prefix("uni")
        && h.len() >= 4
        && h.is_char_boundary(4)
    {
        return hex(&h[..4]);
    }
    if let Some(h) = base.strip_prefix('u')
        && (4..=6).contains(&h.len())
        && h.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return hex(h);
    }
    if let Some(first) = base.split('_').next()
        && first != base
    {
        return name_to_unicode(first);
    }
    None
}

/// A code → Unicode map from a `ToUnicode` CMap: `bfchar` and `bfrange` (single code points;
/// ligatures keep their first character).
#[derive(Clone, Debug, Default)]
pub struct ToUnicode {
    map: HashMap<u32, char>,
    /// Bytes per code from the first `codespacerange` (1 or 2).
    pub code_bytes: usize,
}

impl ToUnicode {
    /// Parses a CMap; at most `max` entries.
    pub fn parse(data: &[u8], max: usize) -> ToUnicode {
        let mut out = ToUnicode {
            map: HashMap::new(),
            code_bytes: 0,
        };
        let mut lx = Lexer::new(data, 0, 4);
        lx.refs = false;
        let mut operands: Vec<Object> = Vec::new();
        let code = |s: &[u8]| s.iter().take(4).fold(0u32, |a, &b| a << 8 | u32::from(b));
        let uni = |s: &[u8]| -> Option<char> {
            let units: Vec<u16> = s
                .chunks(2)
                .map(|c| u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)]))
                .collect();
            char::decode_utf16(units).next()?.ok()
        };
        let mut steps = 0usize;
        while let Some(t) = lx.token() {
            steps += 1;
            if steps > 4 * max + 1000 {
                break;
            }
            match t {
                Ok(Token::Obj(o)) => operands.push(o),
                Ok(Token::Op(b"endcodespacerange")) => {
                    if out.code_bytes == 0
                        && let Some(s) = operands.first().and_then(Object::as_str)
                    {
                        out.code_bytes = s.len().clamp(1, 4);
                    }
                    operands.clear();
                }
                Ok(Token::Op(b"endbfchar")) => {
                    for pair in operands.chunks(2) {
                        if let [Object::Str(src), Object::Str(dst)] = pair
                            && let Some(c) = uni(dst)
                            && out.map.len() < max
                        {
                            out.map.insert(code(src), c);
                        }
                    }
                    operands.clear();
                }
                Ok(Token::Op(b"endbfrange")) => {
                    for tri in operands.chunks(3) {
                        let [Object::Str(lo), Object::Str(hi), dst] = tri else {
                            continue;
                        };
                        let (lo, hi) = (code(lo), code(hi));
                        if hi < lo || hi - lo > 65_535 {
                            continue;
                        }
                        for (k, c) in (lo..=hi).enumerate() {
                            if out.map.len() >= max {
                                break;
                            }
                            let ch = match dst {
                                Object::Str(d) => {
                                    uni(d).and_then(|f| char::from_u32(u32::from(f) + k as u32))
                                }
                                Object::Array(a) => a.get(k).and_then(Object::as_str).and_then(uni),
                                _ => None,
                            };
                            if let Some(ch) = ch {
                                out.map.insert(c, ch);
                            }
                        }
                    }
                    operands.clear();
                }
                Ok(Token::Op(_)) => operands.clear(),
                Err(_) => {}
            }
        }
        out
    }

    /// The character for `code`.
    pub fn get(&self, code: u32) -> Option<char> {
        self.map.get(&code).copied()
    }

    /// Whether the map is empty.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_tables() {
        assert_eq!(standard_name(b'A'), Some("A"));
        assert_eq!(standard_name(0x27), Some("quoteright"));
        assert_eq!(base_name(Base::WinAnsi, 0x80), Some("Euro"));
        assert_eq!(base_name(Base::MacRoman, 0x8E), Some("eacute"));
        assert_eq!(name_to_unicode("eacute"), Some('é'));
        assert_eq!(name_to_unicode("uni0E01"), Some('\u{0E01}'));
        assert_eq!(name_to_unicode("u1F600"), Some('\u{1F600}'));
        assert_eq!(name_to_unicode("a.sc"), Some('a'));
        assert_eq!(name_to_unicode("f_i"), Some('f'));
        assert_eq!(name_to_unicode("nonsense"), None);
    }

    #[test]
    fn to_unicode_cmap() {
        let cmap = b"1 begincodespacerange <0000> <FFFF> endcodespacerange
            2 beginbfchar <0003> <0020> <0024> <0041> endbfchar
            2 beginbfrange <0010> <0012> <0061> <0020> <0021> [<0E01> <0E02>] endbfrange";
        let t = ToUnicode::parse(cmap, 1000);
        assert_eq!(t.code_bytes, 2);
        assert_eq!(t.get(3), Some(' '));
        assert_eq!(t.get(0x24), Some('A'));
        assert_eq!(t.get(0x12), Some('c'));
        assert_eq!(t.get(0x21), Some('\u{0E02}'));
        assert_eq!(t.get(0x99), None);
    }
}
