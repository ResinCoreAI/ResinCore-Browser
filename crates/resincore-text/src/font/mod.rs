//! OpenType/TrueType font parsing (phase-2 design §5).
//!
//! [`Font`] takes font **bytes** (never a path) and checks the table directory once; every later
//! read is bounds-checked, so a hostile web font yields an error or an empty result, never a
//! panic. Supported tables: `cmap` (formats 4, 12), `head`, `hhea`, `hmtx`, `maxp`, `loca`,
//! `glyf` (composites with a depth limit), `OS/2`, `name`, `post`, `GDEF`, `GSUB`, `GPOS`.
//! CFF outlines are rejected by [`Font::parse`]; variable fonts load as their default instance
//! (variations are not applied). WOFF 1.0 and WOFF 2.0 files are decoded to sfnt by [`woff`]
//! ([`Font::from_web_font`]).
//!
//! Conventions shared with layout and raster:
//! - Outlines from [`Font::glyph_outline`] are in **font units, y up**, origin at the glyph's pen
//!   position. Scale by `size_px / units_per_em` and flip y to draw.
//! - [`FontMetrics`] values are in font units; [`FontMetrics::to_px64`] converts to 1/64 px with
//!   the same integer rounding the shaper uses.
//!
//! Reading font files from disk lives in [`index`] (plain `std::fs`, called by the shell);
//! everything else here is pure.

use std::fmt;
use std::sync::Arc;

pub(crate) mod cmap;
pub mod fallback;
pub(crate) mod glyf;
pub mod index;
pub(crate) mod layout;
pub(crate) mod read;
mod set;
mod tables;
pub mod test_fonts;
mod validate;
pub mod woff;

pub use index::{FontIndex, FontIndexEntry, FontIndexError, ScriptCoverage};
pub use set::{
    FaceDescriptor, Family, FontId, FontSet, GenericFamily, MAX_FAMILIES_MATCHED, MAX_FONTS_IN_SET,
    SYNTHETIC_BOLD_THRESHOLD,
};
pub use woff::{WebFontFormat, decode_web_font, sniff_web_font};

use read::Bytes;

/// Limits for parsing and shaping one font (phase-2 design §13, `FontLimits`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FontLimits {
    /// Largest accepted font file (bytes). Default 32 MiB.
    pub max_file_bytes: usize,
    /// Deepest composite glyph nesting. Default 8.
    pub max_composite_depth: u32,
    /// Successful lookup applications per shaped run, nested contextual ones included.
    /// Default 10,000. When the budget runs out, shaping stops applying lookups and reports
    /// `truncated` (see [`crate::shape::shape_with_stats`]); it does not fail.
    pub max_lookup_applications: u32,
    /// Most glyphs in one shaped run (input characters and glyphs added by substitution).
    /// Default 1,000,000.
    pub max_glyphs_per_run: usize,
}

impl Default for FontLimits {
    fn default() -> Self {
        FontLimits {
            max_file_bytes: 32 * 1024 * 1024,
            max_composite_depth: 8,
            max_lookup_applications: 10_000,
            max_glyphs_per_run: 1_000_000,
        }
    }
}

/// Most components visited while drawing one glyph outline (all nesting levels together).
pub const MAX_OUTLINE_COMPONENTS: usize = 256;
/// Most points decoded while drawing one glyph outline (all components together).
pub const MAX_OUTLINE_POINTS: usize = 65_536;

/// Why a font could not be parsed or a glyph could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FontError {
    /// The file is larger than [`FontLimits::max_file_bytes`].
    TooLarge,
    /// The face index is not in the file (or the file is not a font).
    FaceIndex,
    /// A required table is missing.
    MissingTable(&'static str),
    /// Structurally broken data; the string names the table or field.
    Malformed(&'static str),
    /// A valid font that uses something this phase does not support (CFF outlines, ...).
    Unsupported(&'static str),
    /// The glyph id is not below `maxp.numGlyphs`.
    GlyphOutOfRange,
    /// A [`FontLimits`] or outline limit was hit; the string names it.
    Limit(&'static str),
}

impl fmt::Display for FontError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FontError::TooLarge => write!(f, "font file too large"),
            FontError::FaceIndex => write!(f, "face index not found"),
            FontError::MissingTable(t) => write!(f, "missing table {t}"),
            FontError::Malformed(t) => write!(f, "malformed font data: {t}"),
            FontError::Unsupported(t) => write!(f, "unsupported font feature: {t}"),
            FontError::GlyphOutOfRange => write!(f, "glyph id out of range"),
            FontError::Limit(t) => write!(f, "font limit reached: {t}"),
        }
    }
}

impl std::error::Error for FontError {}

/// Vertical metrics of a face, in font units (y up; `descender` is usually negative).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct FontMetrics {
    /// Font units per em (`head.unitsPerEm`).
    pub units_per_em: u16,
    /// Distance from baseline to the top of the line box (`OS/2` typo metrics when the font sets
    /// `USE_TYPO_METRICS`, otherwise `hhea`).
    pub ascender: i32,
    /// Distance from baseline to the bottom of the line box (negative below the baseline).
    pub descender: i32,
    /// Extra gap between lines.
    pub line_gap: i32,
    /// Height of lowercase `x` (`OS/2.sxHeight`, else the `x` glyph's top, else half an em).
    pub x_height: i32,
    /// Height of capitals (`OS/2.sCapHeight`, else the `H` glyph's top, else 0.7 em). Additive.
    pub cap_height: i32,
    /// Top of the underline relative to the baseline (`post.underlinePosition`). Additive.
    pub underline_position: i32,
    /// Underline thickness (`post.underlineThickness`). Additive.
    pub underline_thickness: i32,
}

impl FontMetrics {
    /// Converts font units to 1/64 px at `size_px`, rounding half away from zero. This is the
    /// same integer rule the shaper uses for advances and offsets.
    pub fn to_px64(&self, units: i32, size_px: f32) -> i32 {
        scale_to_px64(units, size_px_to_64(size_px), self.units_per_em)
    }
}

/// `size_px` as integer 1/64 px (the only float step of the scaling path). Non-finite or
/// negative sizes become 0.
pub(crate) fn size_px_to_64(size_px: f32) -> i64 {
    if !size_px.is_finite() || size_px <= 0.0 {
        return 0;
    }
    let v = (size_px * 64.0).round();
    if v > 1_000_000_000.0 {
        1_000_000_000
    } else {
        v as i64
    }
}

/// `units * size64 / upem`, rounded half away from zero, saturated to `i32`.
pub(crate) fn scale_to_px64(units: i32, size64: i64, upem: u16) -> i32 {
    let upem = i64::from(upem.max(1));
    let n = i64::from(units) * size64;
    let half = upem / 2;
    let q = if n >= 0 {
        (n + half) / upem
    } else {
        -((-n + half) / upem)
    };
    q.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// Receives a glyph outline (font units, y up). Implemented by the rasterizer side
/// (`resincore-gfx`), so neither crate depends on the other.
pub trait OutlineBuilder {
    /// Starts a new contour at `(x, y)`.
    fn move_to(&mut self, x: f32, y: f32);
    /// Straight segment to `(x, y)`.
    fn line_to(&mut self, x: f32, y: f32);
    /// Quadratic Bézier with control point `(x1, y1)` ending at `(x, y)`.
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32);
    /// Closes the current contour back to its start point.
    fn close(&mut self);
}

/// A glyph's bounding box from the `glyf` header, in font units (y up). Additive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlyphBox {
    /// Left edge.
    pub x_min: i16,
    /// Bottom edge.
    pub y_min: i16,
    /// Right edge.
    pub x_max: i16,
    /// Top edge.
    pub y_max: i16,
}

#[derive(Clone)]
enum Data {
    Static(&'static [u8]),
    Shared(Arc<[u8]>),
}

impl Data {
    fn bytes(&self) -> &[u8] {
        match self {
            Data::Static(b) => b,
            Data::Shared(b) => b,
        }
    }
}

/// Byte range of a table inside the file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TableRange {
    pub(crate) off: u32,
    pub(crate) len: u32,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Tables {
    pub(crate) head: TableRange,
    pub(crate) hhea: TableRange,
    pub(crate) hmtx: TableRange,
    pub(crate) maxp: TableRange,
    pub(crate) cmap: TableRange,
    pub(crate) loca: TableRange,
    pub(crate) glyf: TableRange,
    pub(crate) os2: Option<TableRange>,
    pub(crate) name: Option<TableRange>,
    pub(crate) post: Option<TableRange>,
    pub(crate) gdef: Option<TableRange>,
    pub(crate) gsub: Option<TableRange>,
    pub(crate) gpos: Option<TableRange>,
}

/// A parsed TrueType face. Cheap to clone (the bytes are shared).
#[derive(Clone)]
pub struct Font {
    data: Data,
    limits: FontLimits,
    pub(crate) tables: Tables,
    pub(crate) units_per_em: u16,
    pub(crate) num_glyphs: u16,
    pub(crate) num_hmetrics: u16,
    pub(crate) long_loca: bool,
    /// Absolute offset and format of the chosen `cmap` subtable, and whether it is a symbol map.
    pub(crate) cmap_sub: Option<cmap::Subtable>,
    metrics: FontMetrics,
    weight: u16,
    italic: bool,
}

impl fmt::Debug for Font {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Font")
            .field("bytes", &self.data.bytes().len())
            .field("units_per_em", &self.units_per_em)
            .field("num_glyphs", &self.num_glyphs)
            .finish()
    }
}

impl Font {
    /// Parses face `index` of a TrueType file or collection (`ttcf`).
    pub fn parse(data: Arc<[u8]>, index: u32, limits: &FontLimits) -> Result<Font, FontError> {
        Font::from_data(Data::Shared(data), index, limits)
    }

    /// Parses face 0 of a web font file: WOFF 1.0, WOFF 2.0 (decoded to sfnt first, within
    /// [`FontLimits::max_file_bytes`]) or a plain TrueType file. Additive.
    pub fn from_web_font(bytes: &[u8], limits: &FontLimits) -> Result<Font, FontError> {
        let sfnt = woff::decode_web_font(bytes, limits.max_file_bytes)?;
        Font::parse(Arc::from(sfnt), 0, limits)
    }

    /// Like [`Font::parse`] for bytes that live for the whole program (embedded fonts). Additive.
    pub fn parse_static(
        data: &'static [u8],
        index: u32,
        limits: &FontLimits,
    ) -> Result<Font, FontError> {
        Font::from_data(Data::Static(data), index, limits)
    }

    /// Number of faces in a file: the `ttcf` count for collections, 1 for a single font, 0 if the
    /// bytes are not a TrueType/OpenType file. Additive.
    pub fn face_count(data: &[u8]) -> u32 {
        tables::face_count(Bytes(data))
    }

    fn from_data(data: Data, index: u32, limits: &FontLimits) -> Result<Font, FontError> {
        let bytes = data.bytes();
        if bytes.len() > limits.max_file_bytes {
            return Err(FontError::TooLarge);
        }
        let parsed = tables::parse_face(Bytes(bytes), index)?;
        Ok(Font {
            data,
            limits: *limits,
            tables: parsed.tables,
            units_per_em: parsed.units_per_em,
            num_glyphs: parsed.num_glyphs,
            num_hmetrics: parsed.num_hmetrics,
            long_loca: parsed.long_loca,
            cmap_sub: parsed.cmap_sub,
            metrics: parsed.metrics,
            weight: parsed.weight,
            italic: parsed.italic,
        })
    }

    /// Vertical metrics in font units.
    pub fn metrics(&self) -> FontMetrics {
        self.metrics
    }

    /// Draws `glyph` into `out` (font units, y up). Empty glyphs (space) draw nothing.
    /// Composite glyphs are expanded with an explicit stack, at most
    /// [`FontLimits::max_composite_depth`] levels, [`MAX_OUTLINE_COMPONENTS`] components and
    /// [`MAX_OUTLINE_POINTS`] points.
    pub fn glyph_outline(&self, glyph: u16, out: &mut dyn OutlineBuilder) -> Result<(), FontError> {
        glyf::outline(self, glyph, out)
    }

    /// The limits this face was parsed with (also used when shaping with it). Additive.
    pub fn limits(&self) -> &FontLimits {
        &self.limits
    }

    /// Bytes of the font file the face reads from (the decoded sfnt of a web font).
    pub fn byte_len(&self) -> usize {
        self.data.bytes().len()
    }

    /// Font units per em. Additive.
    pub fn units_per_em(&self) -> u16 {
        self.units_per_em
    }

    /// Whether the table directory of a single-face file lists `tag` (always `false` for a
    /// collection). Additive.
    pub fn has_table(&self, tag: &[u8; 4]) -> bool {
        let b = Bytes(self.data.bytes());
        if b.tag(0) == Some(*b"ttcf") {
            return false;
        }
        let n = b.u16(4).map_or(0, usize::from).min(512);
        (0..n).any(|i| b.tag(12 + i * 16) == Some(*tag))
    }

    /// A variable font (`fvar`): drawn as its default instance, variations are not applied.
    /// Additive.
    pub fn is_variable(&self) -> bool {
        self.has_table(b"fvar")
    }

    /// `maxp.numGlyphs`. Additive.
    pub fn num_glyphs(&self) -> u16 {
        self.num_glyphs
    }

    /// Glyph for `ch` from `cmap`, or `None` if the face does not map it. Additive.
    pub fn glyph_index(&self, ch: char) -> Option<u16> {
        self.glyph_index_u32(ch as u32)
    }

    pub(crate) fn glyph_index_u32(&self, cp: u32) -> Option<u16> {
        let sub = self.cmap_sub?;
        match cmap::lookup(Bytes(self.data.bytes()), sub, cp) {
            Some(0) | None => None,
            Some(g) if g >= self.num_glyphs => None,
            Some(g) => Some(g),
        }
    }

    /// True if `cmap` maps `ch`. Additive.
    pub fn has_glyph(&self, ch: char) -> bool {
        self.glyph_index(ch).is_some()
    }

    /// Horizontal advance of `glyph` in font units (`hmtx`; 0 if out of range). Additive.
    pub fn advance_width(&self, glyph: u16) -> u16 {
        tables::advance_width(self, glyph)
    }

    /// Bounding box from the `glyf` header, or `None` for empty or unreadable glyphs. Additive.
    pub fn glyph_bbox(&self, glyph: u16) -> Option<GlyphBox> {
        glyf::bbox(self, glyph)
    }

    /// Family name: `name` ID 16 (typographic family) if present, else ID 1. Additive.
    pub fn family_name(&self) -> Option<String> {
        self.name(16).or_else(|| self.name(1))
    }

    /// A `name` table string (Unicode/Windows records preferred, English first). Additive.
    pub fn name(&self, name_id: u16) -> Option<String> {
        tables::name_string(self, name_id)
    }

    /// `OS/2.usWeightClass` (400 if absent). Additive.
    pub fn weight(&self) -> u16 {
        self.weight
    }

    /// Italic per `OS/2.fsSelection` / `head.macStyle`. Additive.
    pub fn is_italic(&self) -> bool {
        self.italic
    }

    /// Glyph name from a version 2 `post` table (used by tests and debugging). Additive.
    pub fn glyph_name(&self, glyph: u16) -> Option<String> {
        tables::glyph_name(self, glyph)
    }

    /// Walks every supported table and every glyph outline with bounds checks and returns the
    /// first structural error. Shaping and drawing never need this (they check as they read);
    /// it exists for fuzzing and for rejecting broken fonts early. Additive.
    pub fn validate(&self) -> Result<(), FontError> {
        validate::validate(self)
    }

    pub(crate) fn bytes(&self) -> Bytes<'_> {
        Bytes(self.data.bytes())
    }

    pub(crate) fn table(&self, r: TableRange) -> Option<Bytes<'_>> {
        self.bytes().range(r.off as usize, r.len as usize)
    }

    pub(crate) fn opt_table(&self, r: Option<TableRange>) -> Option<Bytes<'_>> {
        self.table(r?)
    }
}

/// Embedded UI face (ADR 0017): Noto Sans Regular 2.015, Latin/Greek/Cyrillic. The last
/// fallback for non-Thai text and the face the shell's chrome uses.
pub fn embedded_ui_font() -> &'static [u8] {
    include_bytes!("../../data/fonts/NotoSans-Regular.ttf")
}

/// Embedded Thai face (ADR 0017): Noto Sans Thai Regular 2.002. The last fallback for Thai, so
/// Thai never renders as boxes. Additive.
pub fn embedded_thai_font() -> &'static [u8] {
    include_bytes!("../../data/fonts/NotoSansThai-Regular.ttf")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaling_rounds_half_away_from_zero() {
        // 16 px = 1024/64; 1000 upem.
        assert_eq!(scale_to_px64(500, 1024, 1000), 512);
        assert_eq!(scale_to_px64(1, 500, 1000), 1); // 0.5 -> 1
        assert_eq!(scale_to_px64(-1, 500, 1000), -1);
        assert_eq!(scale_to_px64(0, 1024, 1000), 0);
        assert_eq!(size_px_to_64(16.0), 1024);
        assert_eq!(size_px_to_64(f32::NAN), 0);
        assert_eq!(size_px_to_64(-3.0), 0);
        assert_eq!(scale_to_px64(i32::MAX, 1_000_000_000, 1), i32::MAX);
    }

    #[test]
    fn embedded_fonts_parse() {
        let l = FontLimits::default();
        let ui = Font::parse_static(embedded_ui_font(), 0, &l).unwrap();
        let th = Font::parse_static(embedded_thai_font(), 0, &l).unwrap();
        assert_eq!(ui.units_per_em(), 1000);
        assert!(ui.has_glyph('A'));
        assert!(th.has_glyph('ก'));
        assert!(!th.has_glyph('A'));
    }
}
