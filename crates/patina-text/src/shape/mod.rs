//! Text shaping (phase-2 design §5, ARCHITECTURE §10.2): characters to positioned glyphs.
//!
//! Pipeline of [`shape`]:
//! 1. Decode UTF-8; every character of a grapheme cluster gets the byte offset of the cluster
//!    start as its cluster value (so clusters never decrease, even after reordering).
//! 2. Thai preprocessing: `ำ` (U+0E33) becomes NIKHAHIT + SARA AA, and NIKHAHIT moves in front of
//!    the tone marks and other above-base marks before it (`น้ำ` = น ◌ํ ◌้ า).
//! 3. `cmap`, then `GSUB` lookups of the enabled features in lookup-list order (types 1–8).
//! 4. Advances from `hmtx`, then `GPOS` lookups (types 1, 2, 4, 5, 6, 7, 8, 9); mark advances are
//!    zeroed (GDEF class 3, or Unicode marks when the font has no GDEF) and attachments resolved.
//! 5. Thai fallback for fonts without Thai layout data: PUA alternates (Windows convention,
//!    U+F700–U+F71A) when the font has no Thai `GSUB` and maps them, otherwise placement from
//!    glyph bounding boxes when the font has no Thai `GPOS` marks (marks never overlap).
//! 6. Scale to 1/64 px: `round_half_away(units * round(size_px * 64) / units_per_em)` in integers.
//!
//! **Conventions** (layout and raster rely on these):
//! - `advances[i]`: horizontal advance in 1/64 px; marks attached to a base have advance 0.
//! - `offsets[i] = (x, y)`: displacement of the glyph from its pen position in 1/64 px, **y down**
//!   (screen coordinates): the glyph is drawn at `(pen_x + x, baseline_y + y)`, where `pen_x` is
//!   the sum of the advances before glyph `i`. A mark above its base therefore usually has a
//!   negative or zero `y`.
//! - `clusters[i]`: byte offset into `text` of the grapheme cluster the glyph belongs to;
//!   non-decreasing (left-to-right text only in phase 2).
//!
//! Default features: `GSUB` ccmp, locl, rlig, rclt, calt, clig, liga; `GPOS` kern, mark, mkmk,
//! dist, abvm, blwm. [`Feature`] with value 0 turns one off; other tags are turned on.

use std::fmt;

use crate::font::Font;

mod buffer;
mod otl;
mod thai;

pub(crate) use otl::exercise_lookups;

/// Script of a run; selects the OpenType script tag (`DFLT` is the fallback).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Script {
    /// Punctuation, digits, spaces: uses the font's default script.
    #[default]
    Common,
    /// `latn`.
    Latin,
    /// `grek`.
    Greek,
    /// `cyrl`.
    Cyrillic,
    /// `thai`.
    Thai,
    /// Any other script (shaped with the default script and features). Additive.
    Other,
}

impl Script {
    /// Script of one character (coarse: the scripts the phase-2 fonts cover). Additive.
    pub fn of_char(ch: char) -> Script {
        match ch as u32 {
            0x0E01..=0x0E3A | 0x0E40..=0x0E5B => Script::Thai,
            0x0041..=0x005A
            | 0x0061..=0x007A
            | 0x00AA
            | 0x00BA
            | 0x00C0..=0x00D6
            | 0x00D8..=0x00F6
            | 0x00F8..=0x024F
            | 0x1E00..=0x1EFF
            | 0x2C60..=0x2C7F
            | 0xA720..=0xA7FF
            | 0xFB00..=0xFB06
            | 0xFF21..=0xFF3A
            | 0xFF41..=0xFF5A => Script::Latin,
            0x0370..=0x03FF | 0x1F00..=0x1FFF => Script::Greek,
            0x0400..=0x052F | 0x1C80..=0x1C8F | 0x2DE0..=0x2DFF | 0xA640..=0xA69F => {
                Script::Cyrillic
            }
            0x0000..=0x0040
            | 0x005B..=0x0060
            | 0x007B..=0x00BF
            | 0x00D7
            | 0x00F7
            | 0x0300..=0x036F
            | 0x2000..=0x2BFF
            | 0x3000..=0x303F
            | 0xFE00..=0xFE0F
            | 0xFEFF
            | 0xFF00..=0xFF20 => Script::Common,
            _ => Script::Other,
        }
    }

    /// Splits `text` into runs of one script: `(byte range start, end, script)`, appended to
    /// `out`. Common characters and combining marks join the run before them (or the first run).
    /// Additive helper for layout's itemization.
    pub fn runs(text: &str, out: &mut Vec<(u32, u32, Script)>) {
        let mut run_start = 0usize;
        let mut run_script = Script::Common;
        for (i, ch) in text.char_indices() {
            let s = Script::of_char(ch);
            if s == Script::Common || buffer::is_mark_char(ch as u32) {
                continue;
            }
            if run_script == Script::Common {
                run_script = s;
            } else if s != run_script {
                out.push((run_start as u32, i as u32, run_script));
                run_start = i;
                run_script = s;
            }
        }
        if !text.is_empty() {
            out.push((run_start as u32, text.len() as u32, run_script));
        }
    }

    pub(crate) fn ot_tags(self) -> &'static [[u8; 4]] {
        const LATN: [[u8; 4]; 3] = [*b"latn", *b"DFLT", *b"dflt"];
        const GREK: [[u8; 4]; 4] = [*b"grek", *b"DFLT", *b"dflt", *b"latn"];
        const CYRL: [[u8; 4]; 4] = [*b"cyrl", *b"DFLT", *b"dflt", *b"latn"];
        const THAI: [[u8; 4]; 4] = [*b"thai", *b"DFLT", *b"dflt", *b"latn"];
        const DFLT: [[u8; 4]; 3] = [*b"DFLT", *b"dflt", *b"latn"];
        match self {
            Script::Latin => &LATN,
            Script::Greek => &GREK,
            Script::Cyrillic => &CYRL,
            Script::Thai => &THAI,
            Script::Common | Script::Other => &DFLT,
        }
    }
}

/// A feature setting: `value` 0 turns the feature off, 1 turns it on; for alternate
/// substitution features (`aalt`, `salt`, ...) `value` picks alternate `value - 1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Feature {
    /// OpenType feature tag, e.g. `*b"liga"`.
    pub tag: [u8; 4],
    /// 0 = off, 1 = on, n = alternate n - 1.
    pub value: u32,
}

impl Feature {
    /// `Feature { tag, value }`. Additive.
    pub const fn new(tag: &[u8; 4], value: u32) -> Feature {
        Feature { tag: *tag, value }
    }
}

/// One run to shape: one font, one script, left-to-right.
pub struct ShapeRequest<'a> {
    /// The text (one script, no bidi reordering).
    pub text: &'a str,
    /// The face to shape with.
    pub font: &'a Font,
    /// Font size in CSS px (`> 0`, finite).
    pub size_px: f32,
    /// Script of the run.
    pub script: Script,
    /// Feature overrides on top of the defaults.
    pub features: &'a [Feature],
}

/// Shaped glyphs, all in 1/64 px (see the module docs for the conventions).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GlyphRun {
    /// Glyph ids of the font.
    pub glyphs: Vec<u16>,
    /// Horizontal advances, 1/64 px.
    pub advances: Vec<i32>,
    /// `(x, y)` placement from mark positioning, 1/64 px, y down.
    pub offsets: Vec<(i32, i32)>,
    /// Byte offset in `text` of the cluster each glyph belongs to (non-decreasing).
    pub clusters: Vec<u32>,
}

impl GlyphRun {
    /// An empty run. Additive.
    pub fn new() -> GlyphRun {
        GlyphRun::default()
    }

    /// Empties all four vectors, keeping their capacity. Additive.
    pub fn clear(&mut self) {
        self.glyphs.clear();
        self.advances.clear();
        self.offsets.clear();
        self.clusters.clear();
    }

    /// Number of glyphs. Additive.
    pub fn len(&self) -> usize {
        self.glyphs.len()
    }

    /// True if there are no glyphs. Additive.
    pub fn is_empty(&self) -> bool {
        self.glyphs.is_empty()
    }

    /// Sum of the advances (1/64 px). Additive.
    pub fn width(&self) -> i64 {
        self.advances.iter().map(|&a| i64::from(a)).sum()
    }
}

/// Why shaping failed. Lookup budget exhaustion is not an error (see [`ShapeStats`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShapeError {
    /// `size_px` is not finite or not positive.
    InvalidSize,
    /// The text has more characters than `FontLimits::max_glyphs_per_run`.
    TooManyGlyphs,
}

impl fmt::Display for ShapeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ShapeError::InvalidSize => write!(f, "invalid font size"),
            ShapeError::TooManyGlyphs => write!(f, "too many glyphs in one run"),
        }
    }
}

impl std::error::Error for ShapeError {}

/// What happened while shaping. Additive.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShapeStats {
    /// Successful lookup applications (nested ones included).
    pub lookup_applications: u32,
    /// True if `FontLimits::max_lookup_applications` or `max_glyphs_per_run` stopped
    /// substitution/positioning early: the run is complete (every character has a glyph) but
    /// may lack some ligatures, kerning or mark placement. Layout should shape very long text in
    /// smaller runs.
    pub truncated: bool,
    /// Which Thai path placed the marks.
    pub thai_mode: ThaiMode,
}

/// How Thai marks were placed. Additive.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThaiMode {
    /// No Thai marks in the run, or the font's own `GSUB`/`GPOS` placed them.
    #[default]
    Font,
    /// PUA alternate glyphs were substituted (font without Thai `GSUB`).
    Pua,
    /// Marks were placed from glyph bounding boxes (font without Thai `GPOS` marks).
    BoundingBox,
}

/// Shapes `req` into `out` (cleared first).
pub fn shape(req: &ShapeRequest<'_>, out: &mut GlyphRun) -> Result<(), ShapeError> {
    shape_with_stats(req, out).map(|_| ())
}

/// [`shape`], also returning [`ShapeStats`]. Additive.
pub fn shape_with_stats(
    req: &ShapeRequest<'_>,
    out: &mut GlyphRun,
) -> Result<ShapeStats, ShapeError> {
    out.clear();
    let size64 = crate::font::size_px_to_64(req.size_px);
    if size64 <= 0 {
        return Err(ShapeError::InvalidSize);
    }
    let font = req.font;
    let limits = *font.limits();
    if req.text.chars().count() > limits.max_glyphs_per_run {
        return Err(ShapeError::TooManyGlyphs);
    }
    let mut stats = ShapeStats::default();
    let mut buf = buffer::from_text(req.text, font);
    thai::preprocess(&mut buf);
    // SARA AM decomposition adds a glyph per SARA AM.
    if buf.len() > limits.max_glyphs_per_run {
        return Err(ShapeError::TooManyGlyphs);
    }
    buffer::map_glyphs(&mut buf, font);

    let mut budget = otl::Budget::new(&limits);
    let plan = otl::Plan::new(font, req.script, req.features);
    let thai_marks = buf.iter().any(|g| thai::is_thai_mark(g.cp));
    if thai_marks && !plan.has_thai_gsub && thai::pua_substitute(&mut buf, font) {
        stats.thai_mode = ThaiMode::Pua;
    }
    otl::apply_gsub(font, &plan, &mut buf, &mut budget);
    buffer::set_advances(&mut buf, font);
    otl::apply_gpos(font, &plan, &mut buf, &mut budget);
    buffer::zero_mark_advances(&mut buf);
    if thai_marks && stats.thai_mode == ThaiMode::Font && !plan.has_thai_gpos_marks(font) {
        thai::bbox_position(&mut buf, font);
        stats.thai_mode = ThaiMode::BoundingBox;
    }
    buffer::resolve_attachments(&mut buf);
    buffer::hide_default_ignorables(&mut buf, font);
    // A damaged GSUB may name glyphs the font does not have: draw those as .notdef.
    let num_glyphs = font.num_glyphs();
    for g in &mut buf {
        if g.glyph >= num_glyphs {
            g.glyph = 0;
        }
    }
    buffer::write_run(&buf, font.units_per_em(), size64, out);
    stats.lookup_applications = budget.used;
    stats.truncated = budget.truncated;
    Ok(stats)
}
