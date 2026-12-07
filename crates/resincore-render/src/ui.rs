//! Text for the browser chrome (address bar), drawn through the same shaper, display list
//! and rasterizer as pages, with the embedded UI font (phase-2 design §9).

use std::sync::Arc;

use resincore_gfx::{Canvas, DisplayList, FontId, GlyphInstance, Item, Rasterizer, Rgba};
use resincore_layout::adapters::TextShaper;
use resincore_layout::{FontQuery, GlyphRun, PX, Shaper};
use resincore_text::FontSet;

use crate::fonts::{FontGlyphs, embedded_fonts};
use crate::page::PxRect;

/// Longest text the chrome shapes (bytes); the rest is not drawn.
pub const MAX_UI_TEXT: usize = 8 << 10;

/// Chrome text at one size, plus a rasterizer with its glyph cache.
pub struct UiText {
    fonts: Arc<FontSet>,
    size: i32,
    raster: Rasterizer,
}

impl std::fmt::Debug for UiText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UiText").field("size", &self.size).finish()
    }
}

/// One shaped piece: font and glyphs (offsets y up).
type Piece = (FontId, GlyphRun);

impl UiText {
    /// UI text of `size_px` with the embedded fonts (Thai falls back to the Thai face).
    pub fn new(size_px: u32) -> UiText {
        UiText {
            fonts: embedded_fonts(),
            size: (size_px.clamp(1, 256) as i32) * PX,
            raster: Rasterizer::with_glyph_cache_bytes(1 << 20),
        }
    }

    fn query(&self) -> FontQuery {
        FontQuery {
            size: self.size,
            ..FontQuery::default()
        }
    }

    fn shape(&self, text: &str) -> Vec<Piece> {
        let mut end = text.len().min(MAX_UI_TEXT);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let text = &text[..end];
        let shaper = TextShaper::new(&self.fonts);
        let mut spans = Vec::new();
        shaper.split_fonts(text, &self.query(), &mut spans);
        let mut out = Vec::new();
        let mut start = 0usize;
        for (e, font) in spans {
            let e = (e as usize).min(text.len());
            let Some(sub) = text.get(start..e) else {
                continue;
            };
            let mut run = GlyphRun::default();
            shaper.shape(sub, font, self.size, &mut run);
            out.push((FontId(font.0), run));
            start = e;
        }
        out
    }

    /// Advance width of `text` in whole pixels (rounded up).
    pub fn advance(&self, text: &str) -> u32 {
        let w: i64 = self
            .shape(text)
            .iter()
            .map(|(_, r)| i64::from(r.width()))
            .sum();
        u32::try_from((w.max(0) + i64::from(PX) - 1) / i64::from(PX)).unwrap_or(u32::MAX)
    }

    fn metrics(&self) -> (i32, i32) {
        let shaper = TextShaper::new(&self.fonts);
        let m = shaper.metrics(shaper.primary_font(&self.query()), self.size);
        (m.ascent.max(0), m.descent.max(0))
    }

    /// Height of one line box in pixels (ascent + descent of the UI font, rounded up).
    pub fn line_height(&self) -> u32 {
        let (a, d) = self.metrics();
        ((a + d + PX - 1) / PX).max(1) as u32
    }

    /// Append glyph items drawing `text` with the top of its line box at `(x, y)` px.
    pub fn draw(&self, list: &mut DisplayList, x: i32, y: i32, text: &str, color: Rgba) {
        let (ascent, _) = self.metrics();
        let baseline = i64::from(y) * i64::from(PX) + i64::from(ascent);
        let mut pen = i64::from(x) * i64::from(PX);
        let size_px = self.size as f32 / PX as f32;
        let c = |v: i64| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        for (font, run) in self.shape(text) {
            let start = list.glyphs.len() as u32;
            for i in 0..run.glyphs.len() {
                let (dx, dy) = run.offsets.get(i).copied().unwrap_or((0, 0));
                list.glyphs.push(GlyphInstance {
                    glyph: run.glyphs[i],
                    x: c(pen + i64::from(dx)),
                    y: c(baseline - i64::from(dy)),
                });
                pen += i64::from(run.advances.get(i).copied().unwrap_or(0));
            }
            list.items.push(Item::Glyphs {
                font,
                size_px,
                color,
                range: start..list.glyphs.len() as u32,
            });
        }
    }

    /// Raster `list` (chrome rectangles and text) onto `canvas`, only inside `clip`.
    pub fn raster(&mut self, list: &DisplayList, canvas: &mut Canvas, clip: PxRect) {
        self.raster
            .raster(list, &FontGlyphs(&self.fonts), canvas, clip.to_units());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_text_draws_latin_and_thai() {
        let mut ui = UiText::new(14);
        assert!(ui.advance("example.com") > 40);
        assert!(ui.advance("สวัสดี") > 20);
        assert_eq!(ui.advance(""), 0);
        let lh = ui.line_height();
        assert!((14..=30).contains(&lh), "{lh}");
        let mut list = DisplayList::default();
        ui.draw(&mut list, 2, 2, "Ab ไทย", Rgba::BLACK);
        assert!(list.validate().is_ok());
        let mut canvas = Canvas::new(120, 30).expect("canvas");
        canvas.fill(Rgba::WHITE);
        ui.raster(&list, &mut canvas, PxRect::new(0, 0, 120, 30));
        let dark = canvas.pixels.iter().filter(|&&p| p & 0xFF < 0x80).count();
        assert!(dark > 20, "text drew {dark} dark pixels");
    }
}
