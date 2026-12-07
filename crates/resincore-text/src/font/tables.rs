//! Table directory (single fonts and `ttcf` collections) and the small fixed tables:
//! `head`, `hhea`, `hmtx`, `maxp`, `OS/2`, `name`, `post`.

use super::read::Bytes;
use super::{FontError, FontMetrics, TableRange, Tables, cmap};

/// Most table records read from one directory.
const MAX_TABLES: usize = 512;
/// Most faces in a collection.
const MAX_FACES: u32 = 4096;
/// Longest string returned from `name` or `post` (bytes of UTF-8).
const MAX_NAME_BYTES: usize = 1024;

const TAG_TTCF: [u8; 4] = *b"ttcf";

pub(crate) struct ParsedFace {
    pub(crate) tables: Tables,
    pub(crate) units_per_em: u16,
    pub(crate) num_glyphs: u16,
    pub(crate) num_hmetrics: u16,
    pub(crate) long_loca: bool,
    pub(crate) cmap_sub: Option<cmap::Subtable>,
    pub(crate) metrics: FontMetrics,
    pub(crate) weight: u16,
    pub(crate) italic: bool,
}

fn is_sfnt_version(v: u32) -> bool {
    v == 0x0001_0000 || v == u32::from_be_bytes(*b"true")
}

pub(crate) fn face_count(data: Bytes<'_>) -> u32 {
    match data.tag(0) {
        Some(TAG_TTCF) => data.u32(8).unwrap_or(0).min(MAX_FACES),
        Some(t) if is_sfnt_version(u32::from_be_bytes(t)) || &t == b"OTTO" => 1,
        _ => 0,
    }
}

fn face_offset(data: Bytes<'_>, index: u32) -> Result<usize, FontError> {
    match data.tag(0) {
        Some(TAG_TTCF) => {
            let n = data.u32(8).ok_or(FontError::Malformed("ttcf header"))?;
            if index >= n || index >= MAX_FACES {
                return Err(FontError::FaceIndex);
            }
            let at = 12usize + index as usize * 4;
            Ok(data.u32(at).ok_or(FontError::Malformed("ttcf offsets"))? as usize)
        }
        Some(_) if index == 0 => Ok(0),
        Some(_) => Err(FontError::FaceIndex),
        None => Err(FontError::FaceIndex),
    }
}

fn find(records: &[([u8; 4], TableRange)], tag: &[u8; 4]) -> Option<TableRange> {
    records.iter().find(|(t, _)| t == tag).map(|(_, r)| *r)
}

pub(crate) fn parse_face(data: Bytes<'_>, index: u32) -> Result<ParsedFace, FontError> {
    let base = face_offset(data, index)?;
    let version = data.u32(base).ok_or(FontError::FaceIndex)?;
    if version == u32::from_be_bytes(*b"OTTO") {
        return Err(FontError::Unsupported("CFF outlines"));
    }
    if !is_sfnt_version(version) {
        return Err(FontError::FaceIndex);
    }
    let num_tables = data
        .u16(base + 4)
        .ok_or(FontError::Malformed("table directory"))? as usize;
    if num_tables > MAX_TABLES {
        return Err(FontError::Limit("table count"));
    }
    if !data.fits(base + 12, num_tables, 16) {
        return Err(FontError::Malformed("table directory"));
    }
    let mut records = Vec::with_capacity(num_tables);
    for i in 0..num_tables {
        let at = base + 12 + i * 16;
        let tag = data.tag(at).ok_or(FontError::Malformed("table record"))?;
        let off = data
            .u32(at + 8)
            .ok_or(FontError::Malformed("table record"))?;
        let len = data
            .u32(at + 12)
            .ok_or(FontError::Malformed("table record"))?;
        // Tables that do not fit in the file are treated as absent.
        if data.range(off as usize, len as usize).is_some() {
            records.push((tag, TableRange { off, len }));
        }
    }
    let req = |tag: &[u8; 4], name: &'static str| {
        find(&records, tag).ok_or(FontError::MissingTable(name))
    };
    if find(&records, b"glyf").is_none() && find(&records, b"CFF ").is_some() {
        return Err(FontError::Unsupported("CFF outlines"));
    }
    let tables = Tables {
        head: req(b"head", "head")?,
        hhea: req(b"hhea", "hhea")?,
        hmtx: req(b"hmtx", "hmtx")?,
        maxp: req(b"maxp", "maxp")?,
        cmap: req(b"cmap", "cmap")?,
        loca: req(b"loca", "loca")?,
        glyf: req(b"glyf", "glyf")?,
        os2: find(&records, b"OS/2"),
        name: find(&records, b"name"),
        post: find(&records, b"post"),
        gdef: find(&records, b"GDEF"),
        gsub: find(&records, b"GSUB"),
        gpos: find(&records, b"GPOS"),
    };
    let t = |r: TableRange| data.range(r.off as usize, r.len as usize);

    let head = t(tables.head).ok_or(FontError::Malformed("head"))?;
    if head.len() < 54 {
        return Err(FontError::Malformed("head"));
    }
    let units_per_em = head.u16(18).ok_or(FontError::Malformed("head"))?;
    if !(16..=16384).contains(&units_per_em) {
        return Err(FontError::Malformed("head.unitsPerEm"));
    }
    let mac_style = head.u16(44).unwrap_or(0);
    let long_loca = match head.i16(50) {
        Some(0) => false,
        Some(1) => true,
        _ => return Err(FontError::Malformed("head.indexToLocFormat")),
    };

    let maxp = t(tables.maxp).ok_or(FontError::Malformed("maxp"))?;
    let mut num_glyphs = maxp.u16(4).ok_or(FontError::Malformed("maxp"))?;
    // Glyphs without a `loca` entry cannot be drawn; clamp instead of failing.
    let loca_entry = if long_loca { 4 } else { 2 };
    let loca_glyphs = (tables.loca.len as usize / loca_entry).saturating_sub(1);
    num_glyphs = num_glyphs.min(loca_glyphs.min(u16::MAX as usize) as u16);

    let hhea = t(tables.hhea).ok_or(FontError::Malformed("hhea"))?;
    if hhea.len() < 36 {
        return Err(FontError::Malformed("hhea"));
    }
    let hhea_asc = i32::from(hhea.i16(4).unwrap_or(0));
    let hhea_desc = i32::from(hhea.i16(6).unwrap_or(0));
    let hhea_gap = i32::from(hhea.i16(8).unwrap_or(0));
    let mut num_hmetrics = hhea.u16(34).unwrap_or(0);
    let hmtx_max = (tables.hmtx.len / 4).min(u32::from(u16::MAX)) as u16;
    num_hmetrics = num_hmetrics.min(hmtx_max);

    let cmap_sub = t(tables.cmap).and_then(|c| cmap::choose(c, tables.cmap.off as usize));

    let mut metrics = FontMetrics {
        units_per_em,
        ascender: hhea_asc,
        descender: hhea_desc,
        line_gap: hhea_gap,
        x_height: 0,
        cap_height: 0,
        underline_position: -(i32::from(units_per_em) / 10),
        underline_thickness: i32::from(units_per_em) / 20,
    };
    let mut weight = 400;
    let mut italic = mac_style & 2 != 0;
    if let Some(os2) = tables.os2.and_then(t) {
        let version = os2.u16(0).unwrap_or(0);
        if let Some(w) = os2.u16(4) {
            if (1..=1000).contains(&w) {
                weight = w;
            }
        }
        let fs_selection = os2.u16(62).unwrap_or(0);
        italic = italic || fs_selection & 1 != 0;
        if fs_selection & (1 << 7) != 0 && os2.len() >= 78 {
            metrics.ascender = i32::from(os2.i16(68).unwrap_or(0));
            metrics.descender = i32::from(os2.i16(70).unwrap_or(0));
            metrics.line_gap = i32::from(os2.i16(72).unwrap_or(0));
        }
        if version >= 2 && os2.len() >= 90 {
            metrics.x_height = i32::from(os2.i16(86).unwrap_or(0));
            metrics.cap_height = i32::from(os2.i16(88).unwrap_or(0));
        }
    }
    if let Some(post) = tables.post.and_then(t) {
        if post.len() >= 32 {
            let pos = i32::from(post.i16(8).unwrap_or(0));
            let thick = i32::from(post.i16(10).unwrap_or(0));
            if thick > 0 {
                metrics.underline_position = pos;
                metrics.underline_thickness = thick;
            }
        }
    }
    let mut face = ParsedFace {
        tables,
        units_per_em,
        num_glyphs,
        num_hmetrics,
        long_loca,
        cmap_sub,
        metrics,
        weight,
        italic,
    };
    if face.metrics.x_height <= 0 {
        face.metrics.x_height = glyph_top(data, &face, 'x').unwrap_or(i32::from(units_per_em) / 2);
    }
    if face.metrics.cap_height <= 0 {
        face.metrics.cap_height =
            glyph_top(data, &face, 'H').unwrap_or(i32::from(units_per_em) * 7 / 10);
    }
    Ok(face)
}

/// Top of a glyph's bbox, used when `OS/2` lacks x-height / cap-height.
fn glyph_top(data: Bytes<'_>, face: &ParsedFace, ch: char) -> Option<i32> {
    let sub = face.cmap_sub?;
    let g = cmap::lookup(data, sub, ch as u32)?;
    if g == 0 || g >= face.num_glyphs {
        return None;
    }
    let loca = data.range(face.tables.loca.off as usize, face.tables.loca.len as usize)?;
    let glyf = data.range(face.tables.glyf.off as usize, face.tables.glyf.len as usize)?;
    let (start, end) = super::glyf::loca_range(loca, face.long_loca, g)?;
    if end <= start {
        return None;
    }
    let y_max = glyf.i16(start + 8)?;
    Some(i32::from(y_max))
}

pub(crate) fn advance_width(font: &super::Font, glyph: u16) -> u16 {
    if glyph >= font.num_glyphs || font.num_hmetrics == 0 {
        return 0;
    }
    let Some(hmtx) = font.table(font.tables.hmtx) else {
        return 0;
    };
    let i = glyph.min(font.num_hmetrics - 1) as usize;
    hmtx.u16(i * 4).unwrap_or(0)
}

/// Decodes a `name` record: UTF-16BE for Unicode/Windows platforms, ASCII bytes for Macintosh
/// Roman (non-ASCII bytes become U+FFFD).
fn decode_name(bytes: Bytes<'_>, utf16: bool) -> String {
    let mut s = String::new();
    if utf16 {
        let units = (0..bytes.len() / 2).filter_map(|i| bytes.u16(i * 2));
        for c in char::decode_utf16(units) {
            let c = c.unwrap_or(char::REPLACEMENT_CHARACTER);
            if s.len() + c.len_utf8() > MAX_NAME_BYTES {
                break;
            }
            s.push(c);
        }
    } else {
        for i in 0..bytes.len().min(MAX_NAME_BYTES) {
            let b = bytes.u8(i).unwrap_or(b'?');
            s.push(if b.is_ascii() {
                b as char
            } else {
                char::REPLACEMENT_CHARACTER
            });
        }
    }
    s
}

pub(crate) fn name_string(font: &super::Font, name_id: u16) -> Option<String> {
    let name = font.opt_table(font.tables.name)?;
    let count = name.u16(2)? as usize;
    let storage = name.u16(4)? as usize;
    // (rank, record offset): lower rank is better.
    let mut best: Option<(u8, usize)> = None;
    for i in 0..count.min(4096) {
        let at = 6 + i * 12;
        let (Some(pid), Some(eid), Some(lang), Some(nid)) = (
            name.u16(at),
            name.u16(at + 2),
            name.u16(at + 4),
            name.u16(at + 6),
        ) else {
            break;
        };
        if nid != name_id {
            continue;
        }
        let rank = match (pid, eid, lang) {
            (3, 1 | 10, 0x0409) => 0,
            (0, _, _) => 1,
            (3, 1 | 10, _) => 2,
            (1, 0, 0) => 3,
            _ => continue,
        };
        if best.is_none_or(|(r, _)| rank < r) {
            best = Some((rank, at));
        }
    }
    let (_, at) = best?;
    let pid = name.u16(at)?;
    let len = name.u16(at + 8)? as usize;
    let off = name.u16(at + 10)? as usize;
    let bytes = name.range(storage.checked_add(off)?, len)?;
    Some(decode_name(bytes, pid != 1))
}

pub(crate) fn glyph_name(font: &super::Font, glyph: u16) -> Option<String> {
    let post = font.opt_table(font.tables.post)?;
    if post.u32(0)? != 0x0002_0000 {
        return None;
    }
    let n = post.u16(32)?;
    if glyph >= n {
        return None;
    }
    let idx = post.u16(34 + glyph as usize * 2)?;
    if idx < 258 {
        return Some(String::from(*MAC_GLYPH_NAMES.get(idx as usize)?));
    }
    // Pascal strings after the index array; walk to entry idx - 258 (bounded by the table).
    let mut at = 34 + n as usize * 2;
    let target = (idx - 258) as usize;
    let mut k = 0usize;
    loop {
        let len = post.u8(at)? as usize;
        if k == target {
            let bytes = post.range(at + 1, len)?;
            return Some(decode_name(bytes, false));
        }
        at = at.checked_add(1 + len)?;
        k += 1;
    }
}

/// The 258 standard Macintosh glyph names of `post` format 2.
static MAC_GLYPH_NAMES: [&str; 258] = [
    ".notdef",
    ".null",
    "nonmarkingreturn",
    "space",
    "exclam",
    "quotedbl",
    "numbersign",
    "dollar",
    "percent",
    "ampersand",
    "quotesingle",
    "parenleft",
    "parenright",
    "asterisk",
    "plus",
    "comma",
    "hyphen",
    "period",
    "slash",
    "zero",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "colon",
    "semicolon",
    "less",
    "equal",
    "greater",
    "question",
    "at",
    "A",
    "B",
    "C",
    "D",
    "E",
    "F",
    "G",
    "H",
    "I",
    "J",
    "K",
    "L",
    "M",
    "N",
    "O",
    "P",
    "Q",
    "R",
    "S",
    "T",
    "U",
    "V",
    "W",
    "X",
    "Y",
    "Z",
    "bracketleft",
    "backslash",
    "bracketright",
    "asciicircum",
    "underscore",
    "grave",
    "a",
    "b",
    "c",
    "d",
    "e",
    "f",
    "g",
    "h",
    "i",
    "j",
    "k",
    "l",
    "m",
    "n",
    "o",
    "p",
    "q",
    "r",
    "s",
    "t",
    "u",
    "v",
    "w",
    "x",
    "y",
    "z",
    "braceleft",
    "bar",
    "braceright",
    "asciitilde",
    "Adieresis",
    "Aring",
    "Ccedilla",
    "Eacute",
    "Ntilde",
    "Odieresis",
    "Udieresis",
    "aacute",
    "agrave",
    "acircumflex",
    "adieresis",
    "atilde",
    "aring",
    "ccedilla",
    "eacute",
    "egrave",
    "ecircumflex",
    "edieresis",
    "iacute",
    "igrave",
    "icircumflex",
    "idieresis",
    "ntilde",
    "oacute",
    "ograve",
    "ocircumflex",
    "odieresis",
    "otilde",
    "uacute",
    "ugrave",
    "ucircumflex",
    "udieresis",
    "dagger",
    "degree",
    "cent",
    "sterling",
    "section",
    "bullet",
    "paragraph",
    "germandbls",
    "registered",
    "copyright",
    "trademark",
    "acute",
    "dieresis",
    "notequal",
    "AE",
    "Oslash",
    "infinity",
    "plusminus",
    "lessequal",
    "greaterequal",
    "yen",
    "mu",
    "partialdiff",
    "summation",
    "product",
    "pi",
    "integral",
    "ordfeminine",
    "ordmasculine",
    "Omega",
    "ae",
    "oslash",
    "questiondown",
    "exclamdown",
    "logicalnot",
    "radical",
    "florin",
    "approxequal",
    "Delta",
    "guillemotleft",
    "guillemotright",
    "ellipsis",
    "nonbreakingspace",
    "Agrave",
    "Atilde",
    "Otilde",
    "OE",
    "oe",
    "endash",
    "emdash",
    "quotedblleft",
    "quotedblright",
    "quoteleft",
    "quoteright",
    "divide",
    "lozenge",
    "ydieresis",
    "Ydieresis",
    "fraction",
    "currency",
    "guilsinglleft",
    "guilsinglright",
    "fi",
    "fl",
    "daggerdbl",
    "periodcentered",
    "quotesinglbase",
    "quotedblbase",
    "perthousand",
    "Acircumflex",
    "Ecircumflex",
    "Aacute",
    "Edieresis",
    "Egrave",
    "Iacute",
    "Icircumflex",
    "Idieresis",
    "Igrave",
    "Oacute",
    "Ocircumflex",
    "apple",
    "Ograve",
    "Uacute",
    "Ucircumflex",
    "Ugrave",
    "dotlessi",
    "circumflex",
    "tilde",
    "macron",
    "breve",
    "dotaccent",
    "ring",
    "cedilla",
    "hungarumlaut",
    "ogonek",
    "caron",
    "Lslash",
    "lslash",
    "Scaron",
    "scaron",
    "Zcaron",
    "zcaron",
    "brokenbar",
    "Eth",
    "eth",
    "Yacute",
    "yacute",
    "Thorn",
    "thorn",
    "minus",
    "multiply",
    "onesuperior",
    "twosuperior",
    "threesuperior",
    "onehalf",
    "onequarter",
    "threequarters",
    "franc",
    "Gbreve",
    "gbreve",
    "Idotaccent",
    "Scedilla",
    "scedilla",
    "Cacute",
    "cacute",
    "Ccaron",
    "ccaron",
    "dcroat",
];
