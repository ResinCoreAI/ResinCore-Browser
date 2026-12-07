//! Table parsing against the three bundled fonts, collections, CFF rejection, limits and
//! corrupted input. Expected numbers were read from the same files with an independent font
//! library (`head`, `hhea`, `OS/2`, `post`, `hmtx`, `glyf` headers).

use std::sync::Arc;

use resincore_text::{
    Feature, Font, FontError, FontLimits, GlyphBox, GlyphRun, OutlineBuilder, Script, ShapeRequest,
    embedded_thai_font, embedded_ui_font, shape_with_stats,
};

const SARABUN: &[u8] = include_bytes!("../data/fonts/Sarabun-Regular.ttf");

fn parse(bytes: &[u8]) -> Font {
    Font::parse(Arc::from(bytes), 0, &FontLimits::default()).unwrap()
}

fn noto() -> Font {
    Font::parse_static(embedded_ui_font(), 0, &FontLimits::default()).unwrap()
}

fn thai() -> Font {
    Font::parse_static(embedded_thai_font(), 0, &FontLimits::default()).unwrap()
}

/// Counts outline commands and tracks the bounds of every point it is given.
#[derive(Default)]
struct Counter {
    moves: usize,
    lines: usize,
    quads: usize,
    closes: usize,
    open: bool,
    min: (f32, f32),
    max: (f32, f32),
    any: bool,
}

impl Counter {
    fn point(&mut self, x: f32, y: f32) {
        assert!(x.is_finite() && y.is_finite());
        if !self.any {
            self.min = (x, y);
            self.max = (x, y);
            self.any = true;
        }
        self.min = (self.min.0.min(x), self.min.1.min(y));
        self.max = (self.max.0.max(x), self.max.1.max(y));
    }
}

impl OutlineBuilder for Counter {
    fn move_to(&mut self, x: f32, y: f32) {
        assert!(!self.open, "move_to inside an open contour");
        self.open = true;
        self.moves += 1;
        self.point(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        assert!(self.open);
        self.lines += 1;
        self.point(x, y);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        assert!(self.open);
        self.quads += 1;
        self.point(x1, y1);
        self.point(x, y);
    }
    fn close(&mut self) {
        assert!(self.open);
        self.open = false;
        self.closes += 1;
    }
}

fn outline(font: &Font, ch: char) -> (Counter, GlyphBox) {
    let gid = font.glyph_index(ch).unwrap();
    let mut c = Counter::default();
    font.glyph_outline(gid, &mut c).unwrap();
    assert!(!c.open);
    (c, font.glyph_bbox(gid).unwrap())
}

fn within(c: &Counter, b: GlyphBox) -> bool {
    // TrueType control points always lie inside the stored box (it is computed from them).
    c.min.0 >= f32::from(b.x_min)
        && c.min.1 >= f32::from(b.y_min)
        && c.max.0 <= f32::from(b.x_max)
        && c.max.1 <= f32::from(b.y_max)
}

#[test]
fn font_metrics_of_bundled_fonts() {
    let m = noto().metrics();
    assert_eq!(
        (m.units_per_em, m.ascender, m.descender, m.line_gap),
        (1000, 1069, -293, 0)
    );
    assert_eq!((m.x_height, m.cap_height), (536, 714));
    assert_eq!((m.underline_position, m.underline_thickness), (-100, 50));
    assert_eq!(m.to_px64(1000, 16.0), 1024);
    assert_eq!(m.to_px64(-293, 15.625), -293);

    let m = thai().metrics();
    assert_eq!(
        (m.units_per_em, m.ascender, m.descender, m.line_gap),
        (1000, 1061, -450, 0)
    );
    assert_eq!((m.x_height, m.cap_height), (556, 714));

    let m = parse(SARABUN).metrics();
    assert_eq!(
        (m.units_per_em, m.ascender, m.descender, m.line_gap),
        (1000, 1068, -232, 0)
    );
    assert_eq!((m.x_height, m.cap_height), (500, 700));
    assert_eq!((m.underline_position, m.underline_thickness), (-75, 50));
}

#[test]
fn font_names_and_style() {
    let (n, t, s) = (noto(), thai(), parse(SARABUN));
    assert_eq!(n.family_name().as_deref(), Some("Noto Sans"));
    assert_eq!(t.family_name().as_deref(), Some("Noto Sans Thai"));
    assert_eq!(s.family_name().as_deref(), Some("Sarabun"));
    for f in [&n, &t, &s] {
        assert_eq!(f.weight(), 400);
        assert!(!f.is_italic());
    }
    assert_eq!(
        (n.num_glyphs(), t.num_glyphs(), s.num_glyphs()),
        (3884, 140, 777)
    );
    for bytes in [embedded_ui_font(), embedded_thai_font(), SARABUN] {
        assert_eq!(Font::face_count(bytes), 1);
    }
}

#[test]
fn font_cmap_advances_and_glyph_names() {
    let n = noto();
    assert_eq!(n.glyph_index('H'), Some(43));
    assert_eq!(n.glyph_index('o'), Some(82));
    assert_eq!(n.glyph_index('\u{00C1}'), Some(131));
    assert_eq!(n.advance_width(43), 741);
    assert_eq!(n.advance_width(131), 639);
    assert_eq!(n.glyph_name(43).as_deref(), Some("H"));
    assert_eq!(n.glyph_name(131).as_deref(), Some("Aacute"));
    assert!(n.has_glyph('a'));
    assert!(!n.has_glyph('\u{0E01}'));
    assert_eq!(n.glyph_index('\u{10FFFD}'), None);

    let t = thai();
    assert_eq!(t.glyph_index('\u{0E01}'), Some(29));
    assert_eq!(t.glyph_index('\u{0E33}'), Some(90));
    assert_eq!(t.advance_width(29), 600);
    assert_eq!(t.glyph_name(29).as_deref(), Some("uni0E01"));

    let s = parse(SARABUN);
    assert_eq!(s.glyph_index('\u{0E01}'), Some(432));
    assert_eq!(s.advance_width(432), 576);
    // Out of range glyph ids never panic.
    assert_eq!(s.glyph_name(u16::MAX), None);
    assert_eq!(s.glyph_bbox(u16::MAX), None);
    assert_eq!(
        s.advance_width(u16::MAX),
        s.advance_width(s.num_glyphs() - 1)
    );
}

#[test]
fn font_simple_outlines() {
    let n = noto();
    let (c, b) = outline(&n, 'H');
    assert_eq!(
        b,
        GlyphBox {
            x_min: 97,
            y_min: 0,
            x_max: 643,
            y_max: 714
        }
    );
    assert_eq!((c.moves, c.closes, c.quads), (1, 1, 0));
    assert_eq!(c.min, (97.0, 0.0));
    assert_eq!(c.max, (643.0, 714.0));

    let (c, b) = outline(&n, 'o');
    assert_eq!((c.moves, c.closes), (2, 2));
    assert!(c.quads > 0);
    assert!(within(&c, b));
    assert_eq!((b.x_min, b.y_min, b.x_max, b.y_max), (55, -10, 551, 546));

    let (c, b) = outline(&thai(), '\u{0E01}');
    assert_eq!(c.closes, 1);
    assert!(within(&c, b));
    assert_eq!((b.x_min, b.y_min, b.x_max, b.y_max), (66, 0, 519, 558));

    // Empty glyph: space draws nothing.
    let mut c = Counter::default();
    n.glyph_outline(n.glyph_index(' ').unwrap(), &mut c)
        .unwrap();
    assert_eq!(c.moves + c.lines + c.quads + c.closes, 0);
}

#[test]
fn font_composite_outlines() {
    let n = noto();
    // Aacute = A + acute.
    let (c, b) = outline(&n, '\u{00C1}');
    let (a, _) = outline(&n, 'A');
    let (acute, _) = outline(&n, '\u{00B4}');
    assert_eq!(c.closes, a.closes + acute.closes);
    assert!(within(&c, b));
    assert_eq!((b.x_min, b.y_min, b.x_max, b.y_max), (0, 0, 638, 944));

    // SARA AM in Noto Sans Thai is SARA AA + NIKHAHIT.
    let t = thai();
    let (c, b) = outline(&t, '\u{0E33}');
    let (aa, _) = outline(&t, '\u{0E32}');
    let (nik, _) = outline(&t, '\u{0E4D}');
    assert_eq!(c.closes, aa.closes + nik.closes);
    assert!(within(&c, b));

    // Composite depth limit 0 refuses composites but still draws simple glyphs.
    let limits = FontLimits {
        max_composite_depth: 0,
        ..FontLimits::default()
    };
    let f = Font::parse_static(embedded_ui_font(), 0, &limits).unwrap();
    let mut c = Counter::default();
    assert!(matches!(
        f.glyph_outline(131, &mut c),
        Err(FontError::Limit(_))
    ));
    let mut c = Counter::default();
    assert!(f.glyph_outline(43, &mut c).is_ok());
}

#[test]
fn font_glyph_out_of_range() {
    let t = thai();
    let mut c = Counter::default();
    assert_eq!(
        t.glyph_outline(t.num_glyphs(), &mut c),
        Err(FontError::GlyphOutOfRange)
    );
}

#[test]
fn font_every_glyph_outline_stays_in_its_box() {
    for f in [noto(), thai(), parse(SARABUN)] {
        for gid in 0..f.num_glyphs() {
            let mut c = Counter::default();
            f.glyph_outline(gid, &mut c).unwrap();
            assert!(!c.open);
            assert_eq!(c.moves, c.closes);
            if c.any {
                assert!(within(&c, f.glyph_bbox(gid).unwrap()), "glyph {gid}");
            }
        }
    }
}

#[test]
fn font_validate_bundled_fonts() {
    noto().validate().unwrap();
    thai().validate().unwrap();
    parse(SARABUN).validate().unwrap();
}

/// Builds a `ttcf` collection from single-face files: each face keeps its table directory with
/// offsets moved by the face's position in the collection.
fn collection(faces: &[&[u8]]) -> Vec<u8> {
    let header = 12 + 4 * faces.len();
    let mut out = Vec::new();
    out.extend_from_slice(b"ttcf");
    out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    out.extend_from_slice(&(faces.len() as u32).to_be_bytes());
    let mut at = header;
    let mut starts = Vec::new();
    for f in faces {
        starts.push(at);
        out.extend_from_slice(&(at as u32).to_be_bytes());
        at += f.len().next_multiple_of(4);
    }
    for (f, &base) in faces.iter().zip(&starts) {
        let mut face = f.to_vec();
        let n = usize::from(u16::from_be_bytes([face[4], face[5]]));
        for i in 0..n {
            let rec = 12 + 16 * i + 8;
            let off = u32::from_be_bytes(face[rec..rec + 4].try_into().unwrap());
            face[rec..rec + 4].copy_from_slice(&(off + base as u32).to_be_bytes());
        }
        face.resize(f.len().next_multiple_of(4), 0);
        out.extend_from_slice(&face);
    }
    out
}

#[test]
fn font_collections() {
    let ttc = collection(&[embedded_thai_font(), SARABUN]);
    assert_eq!(Font::face_count(&ttc), 2);
    assert_eq!(Font::face_count(SARABUN), 1);
    assert_eq!(Font::face_count(b"nope"), 0);
    let data: Arc<[u8]> = Arc::from(ttc);
    let a = Font::parse(data.clone(), 0, &FontLimits::default()).unwrap();
    let b = Font::parse(data.clone(), 1, &FontLimits::default()).unwrap();
    assert_eq!(a.family_name().as_deref(), Some("Noto Sans Thai"));
    assert_eq!(b.family_name().as_deref(), Some("Sarabun"));
    assert_eq!(b.glyph_index('\u{0E01}'), Some(432));
    a.validate().unwrap();
    b.validate().unwrap();
    assert_eq!(
        Font::parse(data, 2, &FontLimits::default()).err(),
        Some(FontError::FaceIndex)
    );
    // A single face only has index 0.
    assert_eq!(
        Font::parse(Arc::from(SARABUN), 1, &FontLimits::default()).err(),
        Some(FontError::FaceIndex)
    );
}

#[test]
fn font_rejects_cff_and_non_fonts() {
    let mut otf = SARABUN.to_vec();
    otf[..4].copy_from_slice(b"OTTO");
    assert!(matches!(
        Font::parse(Arc::from(otf), 0, &FontLimits::default()),
        Err(FontError::Unsupported(_))
    ));
    assert_eq!(
        Font::parse(
            Arc::from(&b"<html>not a font</html>"[..]),
            0,
            &FontLimits::default()
        )
        .err(),
        Some(FontError::FaceIndex)
    );
    assert!(Font::parse(Arc::from(&[][..]), 0, &FontLimits::default()).is_err());
    let small = FontLimits {
        max_file_bytes: 1000,
        ..FontLimits::default()
    };
    assert_eq!(
        Font::parse(Arc::from(SARABUN), 0, &small).err(),
        Some(FontError::TooLarge)
    );
}

/// Uses a damaged font the way the engine would; nothing here may panic.
fn exercise(bytes: Vec<u8>) {
    let Ok(font) = Font::parse(Arc::from(bytes), 0, &FontLimits::default()) else {
        return;
    };
    let _ = font.validate();
    assert!(font.metrics().units_per_em > 0);
    let _ = font.family_name();
    for gid in (0..font.num_glyphs()).step_by(7) {
        let mut c = Counter::default();
        if font.glyph_outline(gid, &mut c).is_ok() {
            assert!(!c.open);
        }
        let _ = font.glyph_name(gid);
        let _ = font.glyph_bbox(gid);
    }
    let mut out = GlyphRun::new();
    for text in ["กำปั้น ฟ้า ญู่", "office AV", "\u{0E33}\u{0E48}\u{0E4D}"]
    {
        let req = ShapeRequest {
            text,
            font: &font,
            size_px: 16.0,
            script: Script::Thai,
            features: &[Feature::new(b"liga", 1)],
        };
        if let Ok(stats) = shape_with_stats(&req, &mut out) {
            assert!(!out.is_empty() || stats.truncated);
            assert!(out.glyphs.iter().all(|&g| g < font.num_glyphs().max(1)));
            assert!(stats.lookup_applications <= font.limits().max_lookup_applications);
            assert_eq!(out.glyphs.len(), out.advances.len());
            assert_eq!(out.glyphs.len(), out.offsets.len());
            assert_eq!(out.glyphs.len(), out.clusters.len());
            assert!(out.clusters.windows(2).all(|w| w[0] <= w[1]));
            assert!(out.clusters.iter().all(|&c| (c as usize) < text.len()));
        }
    }
}

#[test]
fn font_truncated_files_never_panic() {
    let src = embedded_thai_font();
    let mut len = 0;
    while len < src.len() {
        exercise(src[..len].to_vec());
        len += 1 + len / 9;
    }
}

#[test]
fn font_corrupted_bytes_never_panic() {
    // Deterministic xorshift so failures reproduce.
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for src in [embedded_thai_font(), SARABUN] {
        for _ in 0..150 {
            let mut bytes = src.to_vec();
            let flips = 1 + (next() % 16) as usize;
            for _ in 0..flips {
                // Bias towards the table directory and headers, where damage matters most.
                let span = if next() % 2 == 0 { 512 } else { bytes.len() };
                let at = (next() as usize) % span.min(bytes.len());
                bytes[at] = next() as u8;
            }
            exercise(bytes);
        }
    }
}
