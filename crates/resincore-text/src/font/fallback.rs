//! Platform fallback fonts: per-character fallback past the `font-family` list and the
//! embedded faces, to the fonts the OS ships for scripts ResinCore embeds no face for
//! (Japanese, Korean, Chinese, symbols).
//!
//! # Flow (renderers are sandboxed and never open font files)
//!
//! 1. The renderer finds characters that no face of the page's [`super::FontSet`] maps and
//!    sorts them into [`FallbackClass`]es ([`FallbackClass::for_char`]; Han follows the
//!    element's `lang`).
//! 2. It asks the browser for them: a resource request of kind `SystemFont` whose URL is
//!    [`request_url`] (`resincore-font:<class>?<hex code points>`), never sent to the network.
//! 3. The browser process ([`load_fallback`]) looks the class's [`candidates`] up in the OS
//!    font directories, picks the face that maps most of the characters ([`pick_face`]) and
//!    answers with a small TrueType font holding only their glyphs ([`subset_font`]): CJK
//!    font files are 10–20 MB, larger than one IPC blob, and a renderer needs a few hundred
//!    glyphs of them.
//! 4. The renderer adds the answer with [`super::FontSet::add_fallback_face`]; selection
//!    tries these faces after the `font-family` list and the script order, before the
//!    embedded faces.
//!
//! Only TrueType-outline (`glyf`) faces load (CFF is not supported, see [`super::Font`]), so
//! the lists name `glyf` fonts first: Hiragino (CFF) and Noto Sans CJK (CFF) are tried after
//! the TrueType ones and are skipped when they do not parse.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use super::woff::{OutTable, write_sfnt};
use super::{Font, FontError, FontLimits, glyf};

/// Scheme of a system font request URL ([`request_url`]).
pub const REQUEST_SCHEME: &str = "resincore-font:";
/// Most characters one request asks for.
pub const MAX_REQUEST_CHARS: usize = 1024;
/// Largest subset font [`subset_font`] builds by default (bytes).
pub const MAX_SUBSET_BYTES: usize = 8 << 20;

/// A group of characters that share platform fallback fonts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FallbackClass {
    /// Kana, and Han in Japanese text.
    Japanese,
    /// Hangul, and Han in Korean text.
    Korean,
    /// Han in Simplified Chinese text and Han without a language.
    ChineseSimplified,
    /// Han in Traditional Chinese text (`zh-Hant`, `zh-TW`, `zh-HK`, `zh-MO`).
    ChineseTraditional,
    /// Thai (normally covered by the embedded Noto Sans Thai).
    Thai,
    /// Symbols, arrows, shapes and dingbats (U+2000–U+2BFF and similar).
    Symbols,
}

/// The script group of one character, before the language decides Han.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CharGroup {
    /// Hiragana, Katakana.
    Kana,
    /// Hangul syllables and jamo.
    Hangul,
    /// Han ideographs, CJK punctuation and fullwidth forms.
    Han,
    /// Thai.
    Thai,
    /// Symbols.
    Symbol,
}

/// The [`CharGroup`] of `ch`, `None` for characters no platform fallback is looked up for.
pub fn char_group(ch: char) -> Option<CharGroup> {
    let c = ch as u32;
    Some(match c {
        0x0E00..=0x0E7F => CharGroup::Thai,
        0x3040..=0x30FF | 0x31F0..=0x31FF | 0xFF66..=0xFF9F | 0x1B000..=0x1B16F => CharGroup::Kana,
        0x1100..=0x11FF | 0x3130..=0x318F | 0xA960..=0xA97F | 0xAC00..=0xD7FF | 0xFFA0..=0xFFDC => {
            CharGroup::Hangul
        }
        0x2E80..=0x2FDF
        | 0x3000..=0x303F
        | 0x3190..=0x31EF
        | 0x3200..=0x33FF
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFFEF
        | 0x20000..=0x3FFFF => CharGroup::Han,
        0x2000..=0x2BFF | 0x1F000..=0x1F2FF => CharGroup::Symbol,
        _ => return None,
    })
}

impl FallbackClass {
    /// Every class.
    pub const ALL: [FallbackClass; 6] = [
        FallbackClass::Japanese,
        FallbackClass::Korean,
        FallbackClass::ChineseSimplified,
        FallbackClass::ChineseTraditional,
        FallbackClass::Thai,
        FallbackClass::Symbols,
    ];

    /// The class for `ch` in text of language `lang` (the element's `lang`, BCP 47);
    /// `kana_nearby` says the same text has Kana (Han there is Japanese when no language
    /// says otherwise). `None` for characters no platform fallback is looked up for.
    pub fn for_char(ch: char, lang: Option<&str>, kana_nearby: bool) -> Option<FallbackClass> {
        Some(match char_group(ch)? {
            CharGroup::Kana => FallbackClass::Japanese,
            CharGroup::Hangul => FallbackClass::Korean,
            CharGroup::Thai => FallbackClass::Thai,
            CharGroup::Symbol => FallbackClass::Symbols,
            CharGroup::Han => match lang.map(lang_class) {
                Some(Some(c)) => c,
                _ if kana_nearby => FallbackClass::Japanese,
                _ => FallbackClass::ChineseSimplified,
            },
        })
    }

    /// Short name used in request URLs.
    pub fn code(self) -> &'static str {
        match self {
            FallbackClass::Japanese => "ja",
            FallbackClass::Korean => "ko",
            FallbackClass::ChineseSimplified => "zh-hans",
            FallbackClass::ChineseTraditional => "zh-hant",
            FallbackClass::Thai => "th",
            FallbackClass::Symbols => "sym",
        }
    }

    /// The class named `code` ([`FallbackClass::code`]).
    pub fn from_code(code: &str) -> Option<FallbackClass> {
        FallbackClass::ALL.into_iter().find(|c| c.code() == code)
    }
}

/// The CJK class a language tag asks Han to be drawn in, if any.
fn lang_class(lang: &str) -> Option<FallbackClass> {
    let lower = lang.trim().to_ascii_lowercase();
    let mut parts = lower.split(['-', '_']);
    match parts.next()? {
        "ja" => Some(FallbackClass::Japanese),
        "ko" => Some(FallbackClass::Korean),
        "zh" | "yue" | "cmn" => {
            let traditional = parts.any(|p| matches!(p, "hant" | "tw" | "hk" | "mo"));
            Some(if traditional {
                FallbackClass::ChineseTraditional
            } else {
                FallbackClass::ChineseSimplified
            })
        }
        _ => None,
    }
}

/// The URL of a request for `class` fonts covering `chars` (at most [`MAX_REQUEST_CHARS`]
/// are written): `resincore-font:<code>?<hex>,<hex>,...`.
pub fn request_url(class: FallbackClass, chars: &[char]) -> String {
    let mut s = String::with_capacity(REQUEST_SCHEME.len() + 8 + chars.len() * 6);
    s.push_str(REQUEST_SCHEME);
    s.push_str(class.code());
    s.push('?');
    for (i, c) in chars.iter().take(MAX_REQUEST_CHARS).enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&format!("{:x}", *c as u32));
    }
    s
}

/// Parses a [`request_url`]: the class and the characters (deduplicated, sorted). `None` for
/// anything else, an empty list or more than [`MAX_REQUEST_CHARS`] characters.
pub fn parse_request(url: &str) -> Option<(FallbackClass, Vec<char>)> {
    let rest = url.strip_prefix(REQUEST_SCHEME)?;
    let (code, list) = rest.split_once('?')?;
    let class = FallbackClass::from_code(code)?;
    let mut chars = Vec::new();
    for part in list.split(',') {
        if chars.len() >= MAX_REQUEST_CHARS || part.is_empty() || part.len() > 6 {
            return None;
        }
        let cp = u32::from_str_radix(part, 16).ok()?;
        chars.push(char::from_u32(cp)?);
    }
    chars.sort_unstable();
    chars.dedup();
    (!chars.is_empty()).then_some((class, chars))
}

/// An operating system, for [`candidates`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    /// Windows.
    Windows,
    /// macOS.
    MacOs,
    /// Linux and other Unix systems.
    Linux,
}

impl Os {
    /// The OS this build runs on.
    pub fn current() -> Os {
        if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::MacOs
        } else {
            Os::Linux
        }
    }
}

/// Font file names to try for `class` on `os`, best first. A file's every face is tried.
/// Each list ends with the other CJK fonts so some face is found when the preferred one is
/// not installed.
pub fn candidates(class: FallbackClass, os: Os) -> &'static [&'static str] {
    use FallbackClass as C;
    match (os, class) {
        (Os::Windows, C::Japanese) => &[
            "YuGothR.ttc",
            "YuGothM.ttc",
            "meiryo.ttc",
            "msgothic.ttc",
            "msyh.ttc",
            "malgun.ttf",
            "simsun.ttc",
        ],
        (Os::Windows, C::Korean) => &[
            "malgun.ttf",
            "gulim.ttc",
            "batang.ttc",
            "YuGothR.ttc",
            "msyh.ttc",
        ],
        (Os::Windows, C::ChineseSimplified) => &[
            "msyh.ttc",
            "Deng.ttf",
            "simhei.ttf",
            "simsun.ttc",
            "YuGothR.ttc",
            "msgothic.ttc",
            "malgun.ttf",
        ],
        (Os::Windows, C::ChineseTraditional) => &[
            "msjh.ttc",
            "mingliu.ttc",
            "msyh.ttc",
            "YuGothR.ttc",
            "simsun.ttc",
        ],
        (Os::Windows, C::Thai) => &["LeelawUI.ttf", "Leelawad.ttf", "tahoma.ttf"],
        (Os::Windows, C::Symbols) => &["seguisym.ttf", "segoeui.ttf", "arial.ttf"],
        (Os::MacOs, C::Japanese) => &[
            "Osaka.ttf",
            "Arial Unicode.ttf",
            "AppleGothic.ttf",
            "PingFang.ttc",
            "ヒラギノ角ゴシック W3.ttc",
            "Hiragino Sans GB.ttc",
        ],
        (Os::MacOs, C::Korean) => &[
            "AppleSDGothicNeo.ttc",
            "AppleGothic.ttf",
            "Arial Unicode.ttf",
        ],
        (Os::MacOs, C::ChineseSimplified) => &[
            "PingFang.ttc",
            "STHeiti Light.ttc",
            "Arial Unicode.ttf",
            "Hiragino Sans GB.ttc",
        ],
        (Os::MacOs, C::ChineseTraditional) => {
            &["PingFang.ttc", "STHeiti Medium.ttc", "Arial Unicode.ttf"]
        }
        (Os::MacOs, C::Thai) => &["Thonburi.ttc", "Ayuthaya.ttf", "Arial Unicode.ttf"],
        (Os::MacOs, C::Symbols) => &["Apple Symbols.ttf", "Arial Unicode.ttf"],
        (Os::Linux, C::Japanese) => &[
            "ipaexg.ttf",
            "ipagp.ttf",
            "ipag.ttf",
            "TakaoPGothic.ttf",
            "VL-PGothic-Regular.ttf",
            "fonts-japanese-gothic.ttf",
            "DroidSansFallbackFull.ttf",
            "DroidSansJapanese.ttf",
            "wqy-zenhei.ttc",
            "wqy-microhei.ttc",
            "NotoSansCJK-Regular.ttc",
            "NotoSansCJKjp-Regular.otf",
        ],
        (Os::Linux, C::Korean) => &[
            "NanumGothic.ttf",
            "UnDotum.ttf",
            "DroidSansFallbackFull.ttf",
            "wqy-zenhei.ttc",
            "NotoSansCJK-Regular.ttc",
            "NotoSansCJKkr-Regular.otf",
        ],
        (Os::Linux, C::ChineseSimplified) => &[
            "wqy-microhei.ttc",
            "wqy-zenhei.ttc",
            "DroidSansFallbackFull.ttf",
            "NotoSansCJK-Regular.ttc",
            "NotoSansCJKsc-Regular.otf",
        ],
        (Os::Linux, C::ChineseTraditional) => &[
            "wqy-microhei.ttc",
            "wqy-zenhei.ttc",
            "DroidSansFallbackFull.ttf",
            "NotoSansCJK-Regular.ttc",
            "NotoSansCJKtc-Regular.otf",
        ],
        (Os::Linux, C::Thai) => &[
            "NotoSansThai-Regular.ttf",
            "Loma.ttf",
            "Garuda.ttf",
            "TlwgTypo.ttf",
        ],
        (Os::Linux, C::Symbols) => &[
            "DejaVuSans.ttf",
            "NotoSansSymbols2-Regular.ttf",
            "NotoSansSymbols-Regular.ttf",
            "FreeSerif.ttf",
        ],
    }
}

/// Index into `faces` of the face that maps most of `chars` (the first on a tie); `None` if
/// none maps any.
pub fn pick_face(faces: &[Font], chars: &[char]) -> Option<usize> {
    let mut best: Option<(usize, usize)> = None;
    for (i, f) in faces.iter().enumerate() {
        let n = chars.iter().filter(|&&c| f.has_glyph(c)).count();
        if n > 0 && best.is_none_or(|(_, b)| n > b) {
            best = Some((i, n));
        }
    }
    best.map(|(i, _)| i)
}

/// A TrueType font with the glyphs of `font` that `chars` map to (plus `.notdef` and the
/// components of composite glyphs), and a `cmap` that maps only those characters. Glyph ids,
/// metrics (`head`, `hhea`, `hmtx`, `maxp`, `OS/2`) and names stay as they were; layout
/// tables (`GSUB`, `GPOS`, `GDEF`), hinting and glyph names are dropped. At most `max_bytes`.
pub fn subset_font(font: &Font, chars: &[char], max_bytes: usize) -> Result<Vec<u8>, FontError> {
    let n = font.num_glyphs as usize;
    if n == 0 {
        return Err(FontError::Malformed("maxp"));
    }
    let mut map: Vec<(u32, u16)> = chars
        .iter()
        .filter_map(|&c| {
            font.glyph_index(c)
                .filter(|&g| g != 0)
                .map(|g| (c as u32, g))
        })
        .collect();
    map.sort_unstable();
    map.dedup_by_key(|m| m.0);
    // Glyphs to keep: the mapped ones, `.notdef`, and every component reachable from them.
    let mut keep = vec![false; n];
    let mut stack: Vec<u16> = map.iter().map(|m| m.1).collect();
    stack.push(0);
    let mut parts = Vec::new();
    while let Some(g) = stack.pop() {
        let Some(k) = keep.get_mut(g as usize) else {
            continue;
        };
        if *k {
            continue;
        }
        *k = true;
        parts.clear();
        glyf::components(font, g, &mut parts)?;
        stack.extend(parts.iter().copied().filter(|&c| (c as usize) < n));
    }
    // `glyf` and a long `loca`.
    let mut glyf_out = Vec::new();
    let mut loca = Vec::with_capacity((n + 1) * 4);
    for (g, &k) in keep.iter().enumerate() {
        loca.extend_from_slice(&(glyf_out.len() as u32).to_be_bytes());
        if k {
            if let Some(d) = glyf::glyph_data(font, g as u16)? {
                glyf_out.extend_from_slice(d.0);
                glyf_out.resize(glyf_out.len().div_ceil(4) * 4, 0);
            }
        }
        if glyf_out.len() > max_bytes {
            return Err(FontError::TooLarge);
        }
    }
    loca.extend_from_slice(&(glyf_out.len() as u32).to_be_bytes());
    let copy = |r: super::TableRange| font.table(r).map(|b| b.0.to_vec());
    let mut head = copy(font.tables.head).ok_or(FontError::Malformed("head"))?;
    if head.len() < 54 {
        return Err(FontError::Malformed("head"));
    }
    head[8..12].fill(0); // checkSumAdjustment
    head[50..52].copy_from_slice(&1u16.to_be_bytes()); // indexToLocFormat: long
    let mut tables = vec![
        OutTable {
            tag: *b"head",
            data: head,
        },
        OutTable {
            tag: *b"hhea",
            data: copy(font.tables.hhea).ok_or(FontError::Malformed("hhea"))?,
        },
        OutTable {
            tag: *b"hmtx",
            data: copy(font.tables.hmtx).ok_or(FontError::Malformed("hmtx"))?,
        },
        OutTable {
            tag: *b"maxp",
            data: copy(font.tables.maxp).ok_or(FontError::Malformed("maxp"))?,
        },
        OutTable {
            tag: *b"cmap",
            data: cmap12(&map),
        },
        OutTable {
            tag: *b"loca",
            data: loca,
        },
        OutTable {
            tag: *b"glyf",
            data: glyf_out,
        },
    ];
    for (tag, r) in [(*b"OS/2", font.tables.os2), (*b"name", font.tables.name)] {
        if let Some(data) = r.and_then(copy) {
            tables.push(OutTable { tag, data });
        }
    }
    if let Some(mut post) = font.tables.post.and_then(copy).filter(|p| p.len() >= 32) {
        // Version 3: no glyph names.
        post.truncate(32);
        post[0..4].copy_from_slice(&0x0003_0000u32.to_be_bytes());
        tables.push(OutTable {
            tag: *b"post",
            data: post,
        });
    }
    write_sfnt(0x0001_0000, tables, max_bytes)
}

/// A `cmap` with one (3, 10) format 12 subtable for `map` (sorted by code point).
fn cmap12(map: &[(u32, u16)]) -> Vec<u8> {
    let mut groups: Vec<(u32, u32, u32)> = Vec::new();
    for &(cp, g) in map {
        match groups.last_mut() {
            Some(last) if last.1 + 1 == cp && last.2 + (last.1 - last.0) + 1 == u32::from(g) => {
                last.1 = cp;
            }
            _ => groups.push((cp, cp, u32::from(g))),
        }
    }
    let mut out = Vec::with_capacity(28 + groups.len() * 12);
    out.extend_from_slice(&0u16.to_be_bytes()); // version
    out.extend_from_slice(&1u16.to_be_bytes()); // numTables
    out.extend_from_slice(&3u16.to_be_bytes()); // platform: Windows
    out.extend_from_slice(&10u16.to_be_bytes()); // encoding: UCS-4
    out.extend_from_slice(&12u32.to_be_bytes()); // offset
    out.extend_from_slice(&12u16.to_be_bytes()); // format
    out.extend_from_slice(&0u16.to_be_bytes()); // reserved
    out.extend_from_slice(&(16 + 12 * groups.len() as u32).to_be_bytes()); // length
    out.extend_from_slice(&0u32.to_be_bytes()); // language
    out.extend_from_slice(&(groups.len() as u32).to_be_bytes());
    for (a, b, g) in groups {
        out.extend_from_slice(&a.to_be_bytes());
        out.extend_from_slice(&b.to_be_bytes());
        out.extend_from_slice(&g.to_be_bytes());
    }
    out
}

/// Every font file under the OS font directories, for the name lookup on Linux (walked once
/// per process).
fn all_font_files() -> &'static [PathBuf] {
    static FILES: OnceLock<Vec<PathBuf>> = OnceLock::new();
    FILES.get_or_init(|| super::index::font_files(&super::index::default_font_dirs()))
}

/// Existing files named `name` in the OS font directories.
fn locate(name: &str, os: Os) -> Vec<PathBuf> {
    let dirs = super::index::default_font_dirs();
    let mut found: Vec<PathBuf> = Vec::new();
    match os {
        Os::Windows | Os::MacOs => {
            let mut roots = dirs;
            if os == Os::MacOs {
                roots.push(PathBuf::from("/System/Library/Fonts/Supplemental"));
                roots.push(PathBuf::from("/Library/Fonts/Supplemental"));
            }
            for d in roots {
                let p = d.join(name);
                if p.is_file() {
                    found.push(p);
                }
            }
        }
        Os::Linux => {
            for p in all_font_files() {
                if p.file_name()
                    .and_then(|f| f.to_str())
                    .is_some_and(|f| f.eq_ignore_ascii_case(name))
                {
                    found.push(p.clone());
                }
            }
        }
    }
    found
}

/// Every face of the file at `path` that parses (CFF faces do not).
fn faces_of(path: &Path, limits: &FontLimits) -> Vec<Font> {
    let Ok(data) = super::index::read_font_file(path, limits) else {
        return Vec::new();
    };
    let data: Arc<[u8]> = data;
    (0..Font::face_count(&data).min(64))
        .filter_map(|i| Font::parse(data.clone(), i, limits).ok())
        .collect()
}

/// The browser side of a system font request: looks the class's [`candidates`] up in the OS
/// font directories and returns [`subset_font`] of the face that maps most of `chars`
/// (stopping at the first face that maps them all), or `None` when no installed face maps
/// any. Reads files (blocking); never called in a renderer.
pub fn load_fallback(class: FallbackClass, chars: &[char]) -> Option<Vec<u8>> {
    let limits = FontLimits::default();
    let os = Os::current();
    let mut best: Option<(Font, usize)> = None;
    'files: for name in candidates(class, os) {
        for path in locate(name, os) {
            let faces = faces_of(&path, &limits);
            let Some(i) = pick_face(&faces, chars) else {
                continue;
            };
            let n = chars.iter().filter(|&&c| faces[i].has_glyph(c)).count();
            if best.as_ref().is_none_or(|(_, b)| n > *b) {
                best = Some((faces[i].clone(), n));
            }
            if n == chars.len() {
                break 'files;
            }
        }
    }
    let (font, _) = best?;
    subset_font(&font, chars, MAX_SUBSET_BYTES).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::font::{embedded_thai_font, embedded_ui_font};

    fn embedded() -> (Font, Font) {
        let l = FontLimits::default();
        (
            Font::parse_static(embedded_ui_font(), 0, &l).unwrap(),
            Font::parse_static(embedded_thai_font(), 0, &l).unwrap(),
        )
    }

    #[test]
    fn classes_follow_script_and_language() {
        let f = FallbackClass::for_char;
        assert_eq!(f('あ', None, false), Some(FallbackClass::Japanese));
        assert_eq!(f('한', Some("ja"), false), Some(FallbackClass::Korean));
        assert_eq!(f('中', None, false), Some(FallbackClass::ChineseSimplified));
        assert_eq!(
            f('中', Some("mul"), false),
            Some(FallbackClass::ChineseSimplified)
        );
        assert_eq!(f('中', None, true), Some(FallbackClass::Japanese));
        assert_eq!(f('中', Some("ja-JP"), false), Some(FallbackClass::Japanese));
        assert_eq!(f('中', Some("ko"), true), Some(FallbackClass::Korean));
        assert_eq!(
            f('中', Some("zh-TW"), true),
            Some(FallbackClass::ChineseTraditional)
        );
        assert_eq!(
            f('中', Some("zh-Hant-HK"), false),
            Some(FallbackClass::ChineseTraditional)
        );
        assert_eq!(
            f('中', Some("zh-CN"), true),
            Some(FallbackClass::ChineseSimplified)
        );
        assert_eq!(f('ไ', None, false), Some(FallbackClass::Thai));
        assert_eq!(f('★', None, false), Some(FallbackClass::Symbols));
        assert_eq!(f('A', None, false), None);
        assert_eq!(f('é', Some("ja"), false), None);
    }

    #[test]
    fn request_urls_round_trip() {
        let url = request_url(FallbackClass::Korean, &['한', '국', '어']);
        assert_eq!(url, "resincore-font:ko?d55c,ad6d,c5b4");
        let (class, chars) = parse_request(&url).unwrap();
        assert_eq!(class, FallbackClass::Korean);
        assert_eq!(chars, vec!['국', '어', '한']);
        for class in FallbackClass::ALL {
            assert_eq!(FallbackClass::from_code(class.code()), Some(class));
            assert!(parse_request(&request_url(class, &['\u{1F600}'])).is_some());
        }
        for bad in [
            "resincore-font:ko?",
            "resincore-font:xx?41",
            "resincore-font:ko?d800",
            "resincore-font:ko?1234567",
            "resincore-font:ko?zz",
            "resincore-font:ko",
            "https://example.com/?41",
        ] {
            assert_eq!(parse_request(bad), None, "{bad}");
        }
        let many: Vec<char> = (0x4E00..0x4E00 + MAX_REQUEST_CHARS as u32 + 10)
            .filter_map(char::from_u32)
            .collect();
        let url = request_url(FallbackClass::ChineseSimplified, &many);
        assert_eq!(parse_request(&url).unwrap().1.len(), MAX_REQUEST_CHARS);
        let too_many = format!("{url},4e00");
        assert_eq!(parse_request(&too_many), None);
    }

    #[test]
    fn every_class_has_candidates_on_every_os() {
        for os in [Os::Windows, Os::MacOs, Os::Linux] {
            for class in FallbackClass::ALL {
                assert!(!candidates(class, os).is_empty(), "{os:?} {class:?}");
            }
        }
        assert_eq!(
            candidates(FallbackClass::Japanese, Os::Windows)[0],
            "YuGothR.ttc"
        );
        assert_eq!(
            candidates(FallbackClass::Korean, Os::Windows)[0],
            "malgun.ttf"
        );
        assert_eq!(
            candidates(FallbackClass::ChineseSimplified, Os::Windows)[0],
            "msyh.ttc"
        );
    }

    #[test]
    fn pick_face_takes_the_face_with_the_glyphs() {
        let (ui, thai) = embedded();
        let faces = [ui.clone(), thai.clone()];
        // Latin font first, but only the Thai face maps Thai.
        assert_eq!(pick_face(&faces, &['ไ', 'ท', 'ย']), Some(1));
        assert_eq!(pick_face(&faces, &['A']), Some(0));
        // Most characters wins; a tie keeps the first.
        assert_eq!(pick_face(&faces, &['A', 'B', 'ก']), Some(0));
        assert_eq!(pick_face(&faces, &['A', 'ก']), Some(0));
        assert_eq!(pick_face(&[thai, ui], &['A', 'ก']), Some(0));
        // Nothing maps it.
        assert_eq!(pick_face(&faces, &['中']), None);
        assert_eq!(pick_face(&[], &['A']), None);
    }

    #[test]
    fn subset_keeps_only_the_asked_glyphs() {
        let (ui, thai) = embedded();
        let l = FontLimits::default();
        let bytes = subset_font(&thai, &['ไ', 'ท', 'ย', 'A'], MAX_SUBSET_BYTES).unwrap();
        assert!(bytes.len() < embedded_thai_font().len());
        let sub = Font::parse(Arc::from(bytes), 0, &l).unwrap();
        sub.validate().unwrap();
        assert_eq!(sub.num_glyphs(), thai.num_glyphs());
        assert_eq!(sub.units_per_em(), thai.units_per_em());
        for c in ['ไ', 'ท', 'ย'] {
            let g = sub.glyph_index(c).unwrap();
            assert_eq!(Some(g), thai.glyph_index(c));
            assert_eq!(sub.advance_width(g), thai.advance_width(g));
            assert_eq!(sub.glyph_bbox(g), thai.glyph_bbox(g));
        }
        // Not asked for, or not in the font: unmapped.
        assert!(!sub.has_glyph('ก') && !sub.has_glyph('A'));
        // Other glyphs are empty.
        let other = thai.glyph_index('ก').unwrap();
        assert_eq!(sub.glyph_bbox(other), None);
        // Composite glyphs keep their components (Noto Sans draws 'é' from 'e' and an accent).
        let sub = subset_font(&ui, &['é'], MAX_SUBSET_BYTES).unwrap();
        let sub = Font::parse(Arc::from(sub), 0, &l).unwrap();
        sub.validate().unwrap();
        let g = sub.glyph_index('é').unwrap();
        assert_eq!(sub.glyph_bbox(g), ui.glyph_bbox(g));
        struct Count(usize);
        impl crate::font::OutlineBuilder for Count {
            fn move_to(&mut self, _: f32, _: f32) {
                self.0 += 1;
            }
            fn line_to(&mut self, _: f32, _: f32) {}
            fn quad_to(&mut self, _: f32, _: f32, _: f32, _: f32) {}
            fn close(&mut self) {}
        }
        let (mut a, mut b) = (Count(0), Count(0));
        sub.glyph_outline(g, &mut a).unwrap();
        ui.glyph_outline(g, &mut b).unwrap();
        assert!(a.0 > 1 && a.0 == b.0);
        // Too small a budget.
        assert_eq!(subset_font(&ui, &['é'], 100), Err(FontError::TooLarge));
    }

    #[test]
    fn cmap_groups_merge_runs() {
        let t = cmap12(&[(0x41, 5), (0x42, 6), (0x43, 9), (0x45, 10)]);
        // 3 groups.
        assert_eq!(u32::from_be_bytes([t[24], t[25], t[26], t[27]]), 3);
    }
}
