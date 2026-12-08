//! Fonts (ISO 32000-1 §9.5–9.10): simple fonts (TrueType, Type 1 embedded as CFF, Type 3
//! widths only) and composite fonts (Type 0 with a CIDFontType0 or CIDFontType2 descendant
//! and an `Identity` CMap). Outlines come from the embedded program (`FontFile2`: TrueType
//! through `resincore-text`; `FontFile3`: CFF through [`crate::cff`]); a font that is not
//! embedded, or whose program cannot be read, is drawn with the browser's built-in face
//! through `ToUnicode`, the encoding and glyph names, at the widths the PDF gives.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use resincore_text::font::{Font as TtFont, FontError, FontLimits, OutlineBuilder};
use resincore_vector::geom::{Seg, Transform};

use crate::cff::Cff;
use crate::document::Document;
use crate::encoding::{self, Base, ToUnicode};
use crate::object::{Dict, Object};

/// Most glyph outlines cached per font.
const MAX_CACHED_GLYPHS: usize = 4096;
/// Most `ToUnicode` entries.
const MAX_TO_UNICODE: usize = 65_536;

enum Outlines {
    Tt(Box<TtFont>),
    Cff(Box<Cff>),
    None,
}

/// A loaded font, ready to map codes to glyphs and draw them.
pub struct PdfFont {
    /// Two-byte codes (Type 0).
    pub composite: bool,
    /// Type 3: nothing is drawn (glyph procedures are not run), widths still advance.
    pub type3: bool,
    /// Simple fonts: `/FirstChar` and widths in text space (1/1000 already applied).
    first_char: u32,
    widths: Vec<f64>,
    missing_width: f64,
    /// Composite: default width and per-CID widths (text space).
    dw: f64,
    cid_widths: HashMap<u16, f64>,
    /// Glyph space → text space.
    matrix: Transform,
    outlines: Outlines,
    /// Whether the outlines are the fallback face (glyphs are looked up by Unicode).
    fallback: bool,
    /// Simple fonts: code → glyph (0 = none).
    code_glyph: Vec<u16>,
    /// Composite TrueType: `/CIDToGIDMap` stream.
    cid_to_gid: Option<Vec<u16>>,
    to_unicode: Option<ToUnicode>,
    /// Simple fonts: code → Unicode from the encoding (for the fallback face).
    code_unicode: Vec<Option<char>>,
    cache: RefCell<HashMap<u16, Arc<Vec<Seg>>>>,
}

impl std::fmt::Debug for PdfFont {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PdfFont")
            .field("composite", &self.composite)
            .field("fallback", &self.fallback)
            .finish()
    }
}

fn fallback_face() -> Option<&'static TtFont> {
    static FACE: OnceLock<Option<TtFont>> = OnceLock::new();
    FACE.get_or_init(|| {
        TtFont::parse_static(
            resincore_text::font::embedded_ui_font(),
            0,
            &FontLimits::default(),
        )
        .ok()
    })
    .as_ref()
}

/// Parses an embedded TrueType program, adding minimal `hhea`/`hmtx`/`cmap` tables when a
/// subset left them out (the PDF supplies widths and the code → glyph map).
fn parse_truetype(data: Vec<u8>) -> Option<TtFont> {
    let limits = FontLimits::default();
    match TtFont::parse(Arc::from(data.clone()), 0, &limits) {
        Ok(f) => Some(f),
        Err(FontError::MissingTable(_)) => {
            let fixed = add_missing_tables(&data)?;
            TtFont::parse(Arc::from(fixed), 0, &limits).ok()
        }
        Err(_) => None,
    }
}

fn add_missing_tables(d: &[u8]) -> Option<Vec<u8>> {
    let be16 = |i: usize| -> Option<usize> {
        Some(usize::from(u16::from_be_bytes([
            *d.get(i)?,
            *d.get(i + 1)?,
        ])))
    };
    let be32 = |i: usize| -> Option<usize> {
        let b = d.get(i..i + 4)?;
        Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize)
    };
    let n = be16(4)?;
    if n > 64 {
        return None;
    }
    let mut tables: Vec<([u8; 4], Vec<u8>)> = Vec::new();
    for i in 0..n {
        let r = 12 + i * 16;
        let tag: [u8; 4] = d.get(r..r + 4)?.try_into().ok()?;
        let (off, len) = (be32(r + 8)?, be32(r + 12)?);
        tables.push((tag, d.get(off..off.checked_add(len)?)?.to_vec()));
    }
    let has = |t: &[u8; 4], tables: &[([u8; 4], Vec<u8>)]| tables.iter().any(|(x, _)| x == t);
    if !has(b"hhea", &tables) {
        let mut h = vec![0u8; 36];
        h[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        h[34..36].copy_from_slice(&1u16.to_be_bytes());
        tables.push((*b"hhea", h));
        tables.retain(|(t, _)| t != b"hmtx");
    }
    if !has(b"hmtx", &tables) {
        tables.push((*b"hmtx", vec![0; 4]));
    }
    if !has(b"cmap", &tables) {
        let mut c = Vec::new();
        for v in [0u16, 1, 3, 1] {
            c.extend_from_slice(&v.to_be_bytes());
        }
        c.extend_from_slice(&12u32.to_be_bytes());
        // Format 4 with only the terminating segment.
        for v in [4u16, 24, 0, 2, 2, 0, 0, 0xFFFF, 0, 0xFFFF, 1, 0] {
            c.extend_from_slice(&v.to_be_bytes());
        }
        tables.push((*b"cmap", c));
    }
    tables.sort_by_key(|(t, _)| *t);
    let mut out = Vec::new();
    out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    out.extend_from_slice(&(tables.len() as u16).to_be_bytes());
    out.extend_from_slice(&[0; 6]);
    let mut off = 12 + tables.len() * 16;
    let mut body = Vec::new();
    for (tag, data) in &tables {
        out.extend_from_slice(tag);
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&(off as u32).to_be_bytes());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        body.extend_from_slice(data);
        while body.len() % 4 != 0 {
            body.push(0);
        }
        off = 12 + tables.len() * 16 + body.len();
    }
    out.extend(body);
    Some(out)
}

/// The `CFF ` table of an OpenType (`OTTO`) file, or the bytes themselves.
fn bare_cff(d: Vec<u8>) -> Vec<u8> {
    if !d.starts_with(b"OTTO") {
        return d;
    }
    let n = d
        .get(4..6)
        .map_or(0, |b| usize::from(u16::from_be_bytes([b[0], b[1]])));
    for i in 0..n.min(64) {
        let r = 12 + i * 16;
        if d.get(r..r + 4) == Some(b"CFF ")
            && let Some(b) = d.get(r + 8..r + 16)
        {
            let off = u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize;
            let len = u32::from_be_bytes([b[4], b[5], b[6], b[7]]) as usize;
            if let Some(t) = d.get(off..off.saturating_add(len)) {
                return t.to_vec();
            }
        }
    }
    d
}

struct Builder<'a> {
    out: &'a mut Vec<Seg>,
    max: usize,
}

impl OutlineBuilder for Builder<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        if self.out.len() < self.max {
            self.out.push(Seg::Move((f64::from(x), f64::from(y))));
        }
    }
    fn line_to(&mut self, x: f32, y: f32) {
        if self.out.len() < self.max {
            self.out.push(Seg::Line((f64::from(x), f64::from(y))));
        }
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        if self.out.len() < self.max {
            self.out.push(Seg::Quad(
                (f64::from(x1), f64::from(y1)),
                (f64::from(x), f64::from(y)),
            ));
        }
    }
    fn close(&mut self) {
        if self.out.len() < self.max {
            self.out.push(Seg::Close);
        }
    }
}

fn map_seg(s: Seg, m: &Transform) -> Seg {
    match s {
        Seg::Move(p) => Seg::Move(m.apply(p)),
        Seg::Line(p) => Seg::Line(m.apply(p)),
        Seg::Quad(a, p) => Seg::Quad(m.apply(a), m.apply(p)),
        Seg::Cubic(a, b, p) => Seg::Cubic(m.apply(a), m.apply(b), m.apply(p)),
        Seg::Close => Seg::Close,
    }
}

impl PdfFont {
    /// Width of `code` in text space units (before font size and horizontal scaling).
    pub fn width(&self, code: u32) -> f64 {
        if self.composite {
            return *self.cid_widths.get(&(code as u16)).unwrap_or(&self.dw);
        }
        let i = code.wrapping_sub(self.first_char) as usize;
        if let Some(&w) = self.widths.get(i) {
            return w;
        }
        if !self.widths.is_empty() || self.type3 {
            return self.missing_width;
        }
        // No /Widths (a standard font): the advance of the glyph that will be drawn.
        match (&self.outlines, self.glyph(code)) {
            (Outlines::Tt(f), Some(g)) => {
                f64::from(f.advance_width(g)) / f64::from(f.units_per_em().max(1))
            }
            _ => 0.5,
        }
    }

    /// Splits a string into codes.
    pub fn codes(&self, s: &[u8]) -> Vec<u32> {
        if self.composite {
            s.chunks(2)
                .map(|c| u32::from(c[0]) << 8 | u32::from(*c.get(1).unwrap_or(&0)))
                .collect()
        } else {
            s.iter().map(|&b| u32::from(b)).collect()
        }
    }

    fn glyph(&self, code: u32) -> Option<u16> {
        if self.fallback {
            let face = fallback_face()?;
            let ch = self
                .to_unicode
                .as_ref()
                .and_then(|t| t.get(code))
                .or_else(|| {
                    if self.composite {
                        None
                    } else {
                        self.code_unicode.get(code as usize).copied().flatten()
                    }
                })?;
            return face.glyph_index(ch);
        }
        if !self.composite {
            let g = *self.code_glyph.get(code as usize)?;
            return (g != 0).then_some(g);
        }
        let cid = code as u16;
        match &self.outlines {
            Outlines::Tt(f) => {
                let g = match &self.cid_to_gid {
                    Some(m) => *m.get(usize::from(cid))?,
                    None => cid,
                };
                (g != 0 && g < f.num_glyphs()).then_some(g)
            }
            Outlines::Cff(c) => c.glyph_by_cid(cid).filter(|&g| g != 0),
            Outlines::None => None,
        }
    }

    /// The outline of `code` in text space (1 unit = the font size), or `None` when nothing
    /// is drawn.
    pub fn outline(&self, code: u32) -> Option<Arc<Vec<Seg>>> {
        if self.type3 {
            return None;
        }
        let g = self.glyph(code)?;
        if let Some(o) = self.cache.borrow().get(&g) {
            return Some(o.clone());
        }
        let mut segs = Vec::new();
        match &self.outlines {
            Outlines::Tt(f) => {
                let _ = f.glyph_outline(
                    g,
                    &mut Builder {
                        out: &mut segs,
                        max: 1 << 16,
                    },
                );
            }
            Outlines::Cff(c) => segs = c.outline(g),
            Outlines::None => return None,
        }
        let segs: Vec<Seg> = segs.into_iter().map(|s| map_seg(s, &self.matrix)).collect();
        let segs = Arc::new(segs);
        let mut cache = self.cache.borrow_mut();
        if cache.len() < MAX_CACHED_GLYPHS {
            cache.insert(g, segs.clone());
        }
        Some(segs)
    }

    /// Loads the font dictionary `obj`.
    pub fn load(doc: &Document, obj: &Object) -> Option<PdfFont> {
        let fd = doc.resolve(obj);
        let fd = fd.as_dict()?;
        let subtype = doc.get_in(fd, b"Subtype");
        let subtype = subtype.as_name().unwrap_or(b"Type1");
        let to_unicode = match doc.get_in(fd, b"ToUnicode") {
            Object::Stream(s) => doc
                .decode(&s)
                .ok()
                .map(|d| ToUnicode::parse(&d.data, MAX_TO_UNICODE))
                .filter(|t| !t.is_empty()),
            _ => None,
        };
        if subtype == b"Type0" {
            return Self::load_type0(doc, fd, to_unicode);
        }
        let type3 = subtype == b"Type3";
        let num = |o: &Object| doc.resolve(o).as_f64();
        let mut matrix = Transform::scale(0.001, 0.001);
        if type3
            && let Some(m) = doc.get_in(fd, b"FontMatrix").as_array()
            && m.len() == 6
        {
            let v: Vec<f64> = m.iter().map(|o| num(o).unwrap_or(0.0)).collect();
            matrix = Transform([v[0], v[1], v[2], v[3], v[4], v[5]]);
        }
        let width_scale = if type3 { matrix.0[0] } else { 0.001 };
        let first_char = doc
            .get_in(fd, b"FirstChar")
            .as_i64()
            .unwrap_or(0)
            .clamp(0, 255) as u32;
        let widths: Vec<f64> = doc
            .get_in(fd, b"Widths")
            .as_array()
            .map(|a| {
                a.iter()
                    .take(256)
                    .map(|o| num(o).unwrap_or(0.0) * width_scale)
                    .collect()
            })
            .unwrap_or_default();
        let desc = doc.get_in(fd, b"FontDescriptor");
        let desc = desc.as_dict();
        let missing_width = desc
            .map(|d| doc.get_in(d, b"MissingWidth"))
            .and_then(|o| o.as_f64())
            .unwrap_or(0.0)
            * width_scale;
        let flags = desc
            .map(|d| doc.get_in(d, b"Flags"))
            .and_then(|o| o.as_i64())
            .unwrap_or(0);
        let symbolic = flags & 4 != 0;

        // Encoding: base and differences.
        let enc = doc.get_in(fd, b"Encoding");
        let mut base: Option<Base> = None;
        let mut diffs: HashMap<u8, String> = HashMap::new();
        let base_of = |n: &[u8]| match n {
            b"WinAnsiEncoding" => Some(Base::WinAnsi),
            b"MacRomanEncoding" => Some(Base::MacRoman),
            b"StandardEncoding" => Some(Base::Standard),
            _ => None,
        };
        match &enc {
            Object::Name(n) => base = base_of(n),
            Object::Dict(d) => {
                base = doc.get_in(d, b"BaseEncoding").as_name().and_then(base_of);
                if let Some(a) = doc.get_in(d, b"Differences").as_array() {
                    let mut code: i64 = 0;
                    for o in a.iter().take(1024) {
                        match o {
                            Object::Int(i) => code = *i,
                            Object::Name(n) => {
                                if (0..256).contains(&code) {
                                    diffs.insert(
                                        code as u8,
                                        String::from_utf8_lossy(n).into_owned(),
                                    );
                                }
                                code += 1;
                            }
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
        let has_encoding = !matches!(enc, Object::Null);
        let name_of = |code: u8| -> Option<String> {
            diffs.get(&code).cloned().or_else(|| {
                let b = base.or(if has_encoding || !symbolic {
                    Some(if subtype == b"TrueType" {
                        Base::WinAnsi
                    } else {
                        Base::Standard
                    })
                } else {
                    None
                })?;
                encoding::base_name(b, code).map(str::to_owned)
            })
        };
        let code_unicode: Vec<Option<char>> = (0..=255u8)
            .map(|c| name_of(c).and_then(|n| encoding::name_to_unicode(&n)))
            .collect();

        let mut outlines = Outlines::None;
        let mut code_glyph = vec![0u16; 256];
        let mut fallback = false;
        if !type3 && let Some(desc) = desc {
            if let Object::Stream(s) = doc.get_in(desc, b"FontFile2")
                && let Ok(d) = doc.decode(&s)
                && let Some(f) = parse_truetype(d.data)
            {
                let upem = f64::from(f.units_per_em().max(1));
                matrix = Transform::scale(1.0 / upem, 1.0 / upem);
                let post: OnceLock<HashMap<String, u16>> = OnceLock::new();
                for code in 0..=255u8 {
                    let mut g = None;
                    if !symbolic || diffs.contains_key(&code) {
                        if let Some(n) = name_of(code) {
                            g = encoding::name_to_unicode(&n).and_then(|c| f.glyph_index(c));
                            if g.is_none() {
                                let names = post.get_or_init(|| {
                                    (0..f.num_glyphs().min(4096))
                                        .filter_map(|gid| f.glyph_name(gid).map(|n| (n, gid)))
                                        .collect()
                                });
                                g = names.get(&n).copied();
                            }
                        }
                    }
                    let g = g.or_else(|| f.glyph_index(char::from(code))).or_else(|| {
                        char::from_u32(0xF000 + u32::from(code)).and_then(|c| f.glyph_index(c))
                    });
                    code_glyph[usize::from(code)] = g.unwrap_or(0);
                }
                outlines = Outlines::Tt(Box::new(f));
            } else if let Object::Stream(s) = doc.get_in(desc, b"FontFile3")
                && let Ok(d) = doc.decode(&s)
                && let Some(c) = Cff::parse(bare_cff(d.data))
            {
                matrix = Transform(c.matrix);
                for code in 0..=255u8 {
                    let by_name = if has_encoding || diffs.contains_key(&code) {
                        name_of(code).and_then(|n| c.glyph_by_name(&n))
                    } else {
                        None
                    };
                    code_glyph[usize::from(code)] =
                        by_name.unwrap_or(c.encoding[usize::from(code)]);
                }
                outlines = Outlines::Cff(Box::new(c));
            }
        }
        if !type3 && matches!(outlines, Outlines::None) {
            if let Some(face) = fallback_face() {
                outlines = Outlines::Tt(Box::new(face.clone()));
                let upem = f64::from(face.units_per_em().max(1));
                matrix = Transform::scale(1.0 / upem, 1.0 / upem);
                fallback = true;
            }
        }
        Some(PdfFont {
            composite: false,
            type3,
            first_char,
            widths,
            missing_width,
            dw: 1.0,
            cid_widths: HashMap::new(),
            matrix,
            outlines,
            fallback,
            code_glyph,
            cid_to_gid: None,
            to_unicode,
            code_unicode,
            cache: RefCell::new(HashMap::new()),
        })
    }

    fn load_type0(doc: &Document, fd: &Dict, to_unicode: Option<ToUnicode>) -> Option<PdfFont> {
        let desc_fonts = doc.get_in(fd, b"DescendantFonts");
        let cid_font = doc.resolve(desc_fonts.as_array()?.first()?);
        let cf = cid_font.as_dict()?;
        let num = |o: &Object| doc.resolve(o).as_f64();
        let dw = doc.get_in(cf, b"DW").as_f64().unwrap_or(1000.0) / 1000.0;
        let mut cid_widths = HashMap::new();
        if let Some(w) = doc.get_in(cf, b"W").as_array() {
            let mut i = 0;
            let w: Vec<Object> = w.iter().take(1 << 16).map(|o| doc.resolve(o)).collect();
            while i < w.len() && cid_widths.len() < 1 << 16 {
                let Some(first) = w[i].as_i64() else { break };
                match w.get(i + 1) {
                    Some(Object::Array(a)) => {
                        for (k, v) in a.iter().enumerate() {
                            let cid = first + k as i64;
                            if (0..65536).contains(&cid) {
                                cid_widths.insert(cid as u16, num(v).unwrap_or(0.0) / 1000.0);
                            }
                        }
                        i += 2;
                    }
                    Some(o) => {
                        let (Some(last), Some(v)) =
                            (o.as_i64(), w.get(i + 2).and_then(Object::as_f64))
                        else {
                            break;
                        };
                        let (lo, hi) = (first.max(0), last.min(65535));
                        if hi - lo <= 65535 {
                            for cid in lo..=hi {
                                cid_widths.insert(cid as u16, v / 1000.0);
                            }
                        }
                        i += 3;
                    }
                    None => break,
                }
            }
        }
        let mut outlines = Outlines::None;
        let mut matrix = Transform::scale(0.001, 0.001);
        let mut cid_to_gid = None;
        let mut fallback = false;
        let desc = doc.get_in(cf, b"FontDescriptor");
        if let Some(desc) = desc.as_dict() {
            if let Object::Stream(s) = doc.get_in(desc, b"FontFile2")
                && let Ok(d) = doc.decode(&s)
                && let Some(f) = parse_truetype(d.data)
            {
                let upem = f64::from(f.units_per_em().max(1));
                matrix = Transform::scale(1.0 / upem, 1.0 / upem);
                if let Object::Stream(m) = doc.get_in(cf, b"CIDToGIDMap")
                    && let Ok(m) = doc.decode(&m)
                {
                    cid_to_gid = Some(
                        m.data
                            .chunks_exact(2)
                            .take(1 << 16)
                            .map(|c| u16::from_be_bytes([c[0], c[1]]))
                            .collect(),
                    );
                }
                outlines = Outlines::Tt(Box::new(f));
            } else if let Object::Stream(s) = doc.get_in(desc, b"FontFile3")
                && let Ok(d) = doc.decode(&s)
                && let Some(c) = Cff::parse(bare_cff(d.data))
            {
                matrix = Transform(c.matrix);
                outlines = Outlines::Cff(Box::new(c));
            }
        }
        if matches!(outlines, Outlines::None)
            && let Some(face) = fallback_face()
        {
            outlines = Outlines::Tt(Box::new(face.clone()));
            let upem = f64::from(face.units_per_em().max(1));
            matrix = Transform::scale(1.0 / upem, 1.0 / upem);
            fallback = true;
        }
        Some(PdfFont {
            composite: true,
            type3: false,
            first_char: 0,
            widths: Vec::new(),
            missing_width: 0.0,
            dw,
            cid_widths,
            matrix,
            outlines,
            fallback,
            code_glyph: Vec::new(),
            cid_to_gid,
            to_unicode,
            code_unicode: Vec::new(),
            cache: RefCell::new(HashMap::new()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repaired_truetype_subsets() {
        // The test font minus its cmap and hhea/hmtx still parses after repair.
        let full = resincore_text::font::embedded_ui_font();
        let n = usize::from(u16::from_be_bytes([full[4], full[5]]));
        let mut tables = Vec::new();
        for i in 0..n {
            let r = 12 + i * 16;
            let tag: [u8; 4] = full[r..r + 4].try_into().unwrap();
            let off = u32::from_be_bytes(full[r + 8..r + 12].try_into().unwrap()) as usize;
            let len = u32::from_be_bytes(full[r + 12..r + 16].try_into().unwrap()) as usize;
            if !matches!(&tag, b"cmap" | b"hhea" | b"hmtx" | b"GSUB" | b"GPOS") {
                tables.push((tag, full[off..off + len].to_vec()));
            }
        }
        let mut out = 0x0001_0000u32.to_be_bytes().to_vec();
        out.extend((tables.len() as u16).to_be_bytes());
        out.extend([0; 6]);
        let mut off = 12 + tables.len() * 16;
        let mut body = Vec::new();
        for (tag, d) in &tables {
            out.extend(tag);
            out.extend([0; 4]);
            out.extend((off as u32).to_be_bytes());
            out.extend((d.len() as u32).to_be_bytes());
            body.extend(d);
            while body.len() % 4 != 0 {
                body.push(0);
            }
            off = 12 + tables.len() * 16 + body.len();
        }
        out.extend(body);
        assert!(TtFont::parse(Arc::from(out.clone()), 0, &FontLimits::default()).is_err());
        let f = parse_truetype(out).expect("repaired");
        let mut segs = Vec::new();
        f.glyph_outline(
            36,
            &mut Builder {
                out: &mut segs,
                max: 10_000,
            },
        )
        .unwrap();
        assert!(!segs.is_empty());
    }
}
