//! Fonts for the pipeline: the embedded font set and the rasterizer's [`GlyphSource`] over a
//! `resincore_text::FontSet`.
//!
//! Font ids that reach the rasterizer are `resincore_text::FontId`s: the face index plus the
//! synthetic bold/italic bits that face selection set ([`resincore_text::FontSet::select`]).
//! [`FontGlyphs`] passes the bits on as [`Synthesis`], and `resincore-gfx` emboldens or shears the
//! outline with integer math.

use std::sync::{Arc, OnceLock};

use resincore_gfx::{GlyphSource, OutlineSink, Synthesis};
use resincore_paint::FontId;
use resincore_text::{FontSet, OutlineBuilder};

/// The embedded faces (Noto Sans, then Noto Sans Thai; ADR 0017), parsed once per process.
///
/// Gated tests and the offscreen renderer use only these, so output does not depend on the
/// fonts installed on the machine (phase-2 design §3 rule 5).
pub fn embedded_fonts() -> Arc<FontSet> {
    static SET: OnceLock<Arc<FontSet>> = OnceLock::new();
    SET.get_or_init(|| Arc::new(FontSet::with_embedded()))
        .clone()
}

/// [`GlyphSource`] over a font set: paint's `FontId(n)` is the set's `resincore_text::FontId(n)`
/// (face index and synthesis bits).
#[derive(Clone, Copy, Debug)]
pub struct FontGlyphs<'a>(pub &'a FontSet);

/// Forwards `resincore_text` outline callbacks (font units as `f32`) to the rasterizer's integer
/// sink. TrueType coordinates are integers; composite transforms can produce fractions, which
/// are rounded half away from zero (IEEE `f32` arithmetic, the same on every OS).
struct Bridge<'a> {
    out: &'a mut dyn OutlineSink,
}

fn units(v: f32) -> i32 {
    if !v.is_finite() {
        return 0;
    }
    // Saturating float-to-int cast.
    v.round() as i32
}

impl OutlineBuilder for Bridge<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.out.move_to(units(x), units(y));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.out.line_to(units(x), units(y));
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.out.quad_to(units(x1), units(y1), units(x), units(y));
    }
    fn close(&mut self) {
        self.out.close();
    }
}

impl GlyphSource for FontGlyphs<'_> {
    fn outline(&self, font: FontId, glyph: u16, out: &mut dyn OutlineSink) -> bool {
        let Some(f) = self.0.get(resincore_text::FontId(font.0)) else {
            return false;
        };
        f.glyph_outline(glyph, &mut Bridge { out }).is_ok()
    }

    fn units_per_em(&self, font: FontId) -> u16 {
        self.0
            .get(resincore_text::FontId(font.0))
            .map_or(0, |f| f.units_per_em())
    }

    fn synthesis(&self, font: FontId) -> Synthesis {
        let id = resincore_text::FontId(font.0);
        Synthesis {
            bold: id.synthetic_bold(),
            italic: id.synthetic_italic(),
        }
    }
}
