//! Thai fallback for fonts without Thai layout data (phase-2 design §5, acceptance row T).
//!
//! - **Bounding-box placement:** each reference font is copied with its `GSUB`/`GPOS` (and in a
//!   second variant also `GDEF`) table tags renamed, so the shaper sees a font without Thai
//!   layout data. Every case must place marks so that no two marks of a cluster overlap, marks
//!   above a tall consonant stay left of its ascender, and a tone mark with no upper vowel sits
//!   right above the consonant.
//! - **PUA alternates:** no redistributable font with the Windows Thai PUA glyphs was found, so
//!   the test builds one: Noto Sans Thai without `GSUB`/`GPOS` and with a new `cmap` that also
//!   maps U+F700–U+F71A to distinct glyphs. Expected glyphs follow the Windows convention by
//!   hand (shift down / left / down-left, descender removal).

use std::sync::Arc;

use resincore_text::{
    Font, FontLimits, GlyphRun, OutlineBuilder, Script, ShapeRequest, ThaiMode, shape_with_stats,
};

const NOTO: &[u8] = include_bytes!("../data/fonts/NotoSansThai-Regular.ttf");
const SARABUN: &[u8] = include_bytes!("../data/fonts/Sarabun-Regular.ttf");

fn be16(d: &[u8], at: usize) -> usize {
    u16::from_be_bytes([d[at], d[at + 1]]) as usize
}

/// Renames table tags in the directory (same length, so nothing else moves).
fn rename_tables(src: &[u8], renames: &[(&[u8; 4], &[u8; 4])]) -> Vec<u8> {
    let mut d = src.to_vec();
    let n = be16(&d, 4);
    for i in 0..n {
        let at = 12 + i * 16;
        for (from, to) in renames {
            if &d[at..at + 4] == *from {
                d[at..at + 4].copy_from_slice(*to);
            }
        }
    }
    d
}

fn parse(bytes: Vec<u8>) -> Font {
    Font::parse(Arc::from(bytes), 0, &FontLimits::default()).unwrap()
}

fn shape_thai(font: &Font, text: &str) -> (GlyphRun, ThaiMode) {
    let mut out = GlyphRun::new();
    let stats = shape_with_stats(
        &ShapeRequest {
            text,
            font,
            size_px: 15.625, // 1/64 px == font unit at 1000 upem
            script: Script::Thai,
            features: &[],
        },
        &mut out,
    )
    .unwrap();
    (out, stats.thai_mode)
}

const TEXTS: &[&str] = &[
    "ก่",
    "ก้",
    "ก๊",
    "ก๋",
    "ก์",
    "กิ",
    "กี",
    "กึ",
    "กื",
    "กั",
    "ก็",
    "กิ่",
    "กี้",
    "กึ๊",
    "กื๋",
    "กั่",
    "กิ์",
    "กุ",
    "กู",
    "กฺ",
    "กุ่",
    "กู้",
    "กำ",
    "ก่ำ",
    "น้ำ",
    "ปิ",
    "ป่",
    "ปี่",
    "ปุ่",
    "ฝั่ง",
    "ฝื้",
    "ฟ้า",
    "ฟึ",
    "ฟ้ำ",
    "ฬ่",
    "ฬิ",
    "ฬี้",
    "ป์",
    "ญุ",
    "ญู",
    "ฐุ",
    "ฐู",
    "ญฺ",
    "ฎุ",
    "ฏู",
    "ฤุ",
    "ที่",
    "ญี่ปุ่น",
    "กุ้ง",
    "เก็บ",
    "ศิลป์",
    "ผู้",
    "โต๊ะ",
    "ก๎",
    "ปู่",
    "ฟุ้",
];

fn is_thai_mark(c: char) -> bool {
    matches!(c as u32, 0x0E31 | 0x0E34..=0x0E3A | 0x0E47..=0x0E4E)
}

fn is_above(c: char) -> bool {
    matches!(c as u32, 0x0E31 | 0x0E34..=0x0E37 | 0x0E47..=0x0E4E)
}

#[derive(Clone, Copy, Debug)]
struct Rect {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
}

impl Rect {
    fn overlaps(&self, o: &Rect) -> bool {
        self.x0 < o.x1 && o.x0 < self.x1 && self.y0 < o.y1 && o.y0 < self.y1
    }
}

struct Points(Vec<(f32, f32)>);

impl OutlineBuilder for Points {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.push((x, y));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.push((x, y));
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.0.push((x1, y1));
        self.0.push((x, y));
    }
    fn close(&mut self) {}
}

/// Checks one shaped text: returns a description of the first violation.
fn check_bbox(font: &Font, text: &str) -> Result<(), String> {
    let (run, mode) = shape_thai(font, text);
    // Characters in shaped order: SARA AM is NIKHAHIT (moved before the above marks) + SARA AA.
    let mut chars: Vec<char> = Vec::new();
    for c in text.chars() {
        if c == '\u{0E33}' {
            let mut at = chars.len();
            while at > 0 && is_above(chars[at - 1]) {
                at -= 1;
            }
            chars.insert(at, '\u{0E4D}');
            chars.push('\u{0E32}');
        } else {
            chars.push(c);
        }
    }
    if chars.iter().any(|&c| is_thai_mark(c)) && mode != ThaiMode::BoundingBox {
        return Err(format!("mode {mode:?}"));
    }
    if run.len() != chars.len() {
        return Err(format!("{} glyphs for {} chars", run.len(), chars.len()));
    }
    let ref_top = i32::from(
        font.glyph_bbox(font.glyph_index('ก').unwrap())
            .unwrap()
            .y_max,
    );
    let tol = 40;
    let gap = 20;
    // Glyph rectangles in font units, y up.
    let mut pen = 0i32;
    let mut rects = Vec::new();
    for i in 0..run.len() {
        let b = font.glyph_bbox(run.glyphs[i]);
        let (ox, oy) = (pen + run.offsets[i].0, -run.offsets[i].1);
        rects.push(b.map(|b| Rect {
            x0: i32::from(b.x_min) + ox,
            y0: i32::from(b.y_min) + oy,
            x1: i32::from(b.x_max) + ox,
            y1: i32::from(b.y_max) + oy,
        }));
        pen += run.advances[i];
    }
    let mut base = 0usize;
    for i in 0..chars.len() {
        if !is_thai_mark(chars[i]) {
            base = i;
            continue;
        }
        if run.advances[i] != 0 {
            return Err(format!("mark {i} has advance {}", run.advances[i]));
        }
        let Some(m) = rects[i] else { continue };
        // No overlap with earlier marks of the cluster.
        for (k, o) in rects.iter().enumerate().take(i).skip(base + 1) {
            if let Some(o) = o {
                if m.overlaps(o) {
                    return Err(format!("mark {i} overlaps mark {k}: {m:?} {o:?}"));
                }
            }
        }
        let Some(b) = rects[base] else { continue };
        if is_above(chars[i]) {
            // Clear of the base's top (or of its body top left of an ascender).
            let mut pts = Points(Vec::new());
            font.glyph_outline(run.glyphs[base], &mut pts).unwrap();
            let base_x = b.x0 - i32::from(font.glyph_bbox(run.glyphs[base]).unwrap().x_min);
            let tall: Vec<&(f32, f32)> = pts
                .0
                .iter()
                .filter(|p| p.1 > (ref_top + tol) as f32)
                .collect();
            if let Some(stem) = tall.iter().map(|p| p.0).reduce(f32::min) {
                let stem = stem as i32 + base_x;
                if m.x1 > stem {
                    return Err(format!("mark {i} reaches the ascender: {m:?} stem {stem}"));
                }
            } else if m.y0 < b.y1 {
                return Err(format!("mark {i} dips into the base: {m:?} {b:?}"));
            }
            let first_above = (base + 1..i).all(|k| !is_above(chars[k]));
            let tone = matches!(chars[i] as u32, 0x0E48..=0x0E4C);
            if first_above && tone && tall.is_empty() && m.y0 != b.y1 + gap {
                return Err(format!("tone {i} not lowered onto the base: {m:?} {b:?}"));
            }
        } else if m.y1 > b.y0.min(0) {
            return Err(format!("lower mark {i} touches the base: {m:?} {b:?}"));
        }
    }
    Ok(())
}

fn bbox_variants(src: &[u8]) -> Vec<Font> {
    vec![
        parse(rename_tables(
            src,
            &[(b"GSUB", b"XSUB"), (b"GPOS", b"XPOS")],
        )),
        parse(rename_tables(
            src,
            &[(b"GSUB", b"XSUB"), (b"GPOS", b"XPOS"), (b"GDEF", b"XDEF")],
        )),
    ]
}

#[test]
fn shape_fallback_bbox_noto_marks_never_overlap() {
    for (v, font) in bbox_variants(NOTO).iter().enumerate() {
        for t in TEXTS {
            check_bbox(font, t).unwrap_or_else(|e| panic!("variant {v} {t}: {e}"));
        }
    }
}

#[test]
fn shape_fallback_bbox_sarabun_marks_never_overlap() {
    for (v, font) in bbox_variants(SARABUN).iter().enumerate() {
        for t in TEXTS {
            check_bbox(font, t).unwrap_or_else(|e| panic!("variant {v} {t}: {e}"));
        }
    }
}

#[test]
fn shape_fallback_not_used_with_thai_layout_data() {
    let font = parse(NOTO.to_vec());
    for t in TEXTS {
        assert_eq!(shape_thai(&font, t).1, ThaiMode::Font, "{t}");
    }
}

/// Noto Sans Thai without GSUB/GPOS, with a format 12 `cmap` that keeps every mapping and adds
/// U+F700 + k -> glyph 100 + k for k in 0..=0x1A.
fn pua_font() -> Font {
    let base = parse(NOTO.to_vec());
    let mut map: Vec<(u32, u16)> = (0u32..0x10000)
        .filter_map(|cp| {
            char::from_u32(cp)
                .and_then(|c| base.glyph_index(c))
                .map(|g| (cp, g))
        })
        .collect();
    for k in 0..=0x1Au32 {
        map.push((0xF700 + k, 100 + k as u16));
    }
    map.sort();
    let mut sub = Vec::new();
    sub.extend_from_slice(&12u16.to_be_bytes());
    sub.extend_from_slice(&0u16.to_be_bytes());
    sub.extend_from_slice(&((16 + 12 * map.len()) as u32).to_be_bytes());
    sub.extend_from_slice(&0u32.to_be_bytes());
    sub.extend_from_slice(&(map.len() as u32).to_be_bytes());
    for (cp, g) in &map {
        sub.extend_from_slice(&cp.to_be_bytes());
        sub.extend_from_slice(&cp.to_be_bytes());
        sub.extend_from_slice(&u32::from(*g).to_be_bytes());
    }
    let mut cmap = vec![0, 0, 0, 1, 0, 3, 0, 10, 0, 0, 0, 12];
    cmap.extend_from_slice(&sub);

    let mut d = rename_tables(NOTO, &[(b"GSUB", b"XSUB"), (b"GPOS", b"XPOS")]);
    while d.len() % 4 != 0 {
        d.push(0);
    }
    let off = d.len() as u32;
    d.extend_from_slice(&cmap);
    let n = be16(&d, 4);
    for i in 0..n {
        let at = 12 + i * 16;
        if &d[at..at + 4] == b"cmap" {
            d[at + 8..at + 12].copy_from_slice(&off.to_be_bytes());
            d[at + 12..at + 16].copy_from_slice(&(cmap.len() as u32).to_be_bytes());
        }
    }
    parse(d)
}

#[test]
fn shape_fallback_pua_alternates() {
    let font = pua_font();
    let g = |c: char| font.glyph_index(c).unwrap();
    let pua = |cp: u32| (100 + (cp - 0xF700)) as u16;
    let cases: &[(&str, Vec<u16>)] = &[
        // Tone on a consonant with nothing above: shift down.
        ("ก่", vec![g('ก'), pua(0xF70A)]),
        ("ก์", vec![g('ก'), pua(0xF70E)]),
        // Upper vowel then tone on a normal consonant: unchanged.
        ("กิ่", vec![g('ก'), g('ิ'), g('่')]),
        // Lower vowel does not count as "above": the tone still shifts down.
        ("กุ่", vec![g('ก'), g('ุ'), pua(0xF70A)]),
        // Tall consonants: vowel shifts left, lone tone shifts down-left, tone after a vowel
        // shifts left.
        ("ปิ", vec![g('ป'), pua(0xF701)]),
        ("ป่", vec![g('ป'), pua(0xF705)]),
        ("ปิ่", vec![g('ป'), pua(0xF701), pua(0xF713)]),
        ("ฝั้", vec![g('ฝ'), pua(0xF710), pua(0xF714)]),
        ("ฟ็", vec![g('ฟ'), pua(0xF712)]),
        ("ฬ๋", vec![g('ฬ'), pua(0xF708)]),
        // SARA AM on a tall consonant: NIKHAHIT shifts left, the tone after it shifts left.
        ("ฟ้ำ", vec![g('ฟ'), pua(0xF711), pua(0xF714), g('า')]),
        // SARA AM on a normal consonant: nothing changes.
        ("น้ำ", vec![g('น'), g('ํ'), g('้'), g('า')]),
        // Removable descender: the consonant loses it.
        ("ญุ", vec![pua(0xF70F), g('ุ')]),
        ("ฐู", vec![pua(0xF700), g('ู')]),
        // Strict descender: the lower vowel shifts down.
        ("ฎุ", vec![g('ฎ'), pua(0xF718)]),
        ("ฏู", vec![g('ฏ'), pua(0xF719)]),
        ("ฏฺ", vec![g('ฏ'), pua(0xF71A)]),
    ];
    for (text, expected) in cases {
        let (run, mode) = shape_thai(&font, text);
        assert_eq!(mode, ThaiMode::Pua, "{text}");
        assert_eq!(&run.glyphs, expected, "{text}");
        assert!(run.offsets.iter().all(|&o| o == (0, 0)), "{text}");
    }
}
