//! Display list to pixels.

use patina_paint::{DisplayList, FontId, GlyphInstance, Item, MAX_GLYPH_SIZE_PX, Rect, Rgba};

use crate::canvas::{Canvas, blend, premultiply, usable};
use crate::coverage::{self, IRect, Line, Lines, SUB_BITS, Scratch, div_round};
use crate::glyph::{
    self, GlyphCache, GlyphKey, GlyphMask, GlyphSource, MAX_GLYPH_CACHE_BYTES, mask_box, place,
};
use crate::image::{ImageSource, NoImages};

/// Deepest clip nesting the rasterizer tracks. Content inside a deeper `PushClip` is not
/// drawn (clipped content never escapes); the push still pairs with its `PopClip`.
pub const MAX_CLIP_DEPTH: usize = 4096;

/// Most items one `raster` call reads (phase-2 design §13); later items are ignored.
pub const MAX_RASTER_ITEMS: usize = 10_000_000;

/// A rasterizer that keeps a glyph cache between frames (phase-2 design §8.2).
///
/// `raster` draws `list` onto `target` with source-over blending and **does not clear** the
/// target first. `viewport` is the area to repaint, in display-list coordinates (1/64 px),
/// where display-list `(0, 0)` is canvas pixel `(0, 0)`; it is rounded to whole pixels and
/// acts as the outermost clip. Repainting a canvas strip by strip gives the same pixels as one
/// full repaint.
pub struct Rasterizer {
    cache: GlyphCache,
    lines: Lines,
    scratch: Scratch,
}

impl Default for Rasterizer {
    fn default() -> Self {
        Self::new()
    }
}

impl Rasterizer {
    /// A rasterizer with the default 8 MiB glyph cache.
    pub fn new() -> Self {
        Self::with_glyph_cache_bytes(MAX_GLYPH_CACHE_BYTES)
    }

    /// A rasterizer whose glyph cache holds at most `bytes` (capped at 8 MiB). With 0 every
    /// glyph is rasterized straight onto the canvas.
    pub fn with_glyph_cache_bytes(bytes: usize) -> Self {
        Self {
            cache: GlyphCache::new(bytes),
            lines: Lines::default(),
            scratch: Scratch::default(),
        }
    }

    /// Bytes held by the glyph cache.
    pub fn glyph_cache_bytes(&self) -> usize {
        self.cache.bytes()
    }

    /// Glyph masks held by the glyph cache.
    pub fn glyph_cache_len(&self) -> usize {
        self.cache.len()
    }

    /// Drops every cached glyph. Call this when a `FontId` starts naming a different font.
    pub fn clear_glyph_cache(&mut self) {
        self.cache.clear();
    }

    /// Draws `list` (see the type docs). Never panics: invalid items (negative sizes, bad
    /// glyph ranges or sizes, unbalanced clips) are skipped or ignored.
    pub fn raster(
        &mut self,
        list: &DisplayList,
        glyphs: &dyn GlyphSource,
        target: &mut Canvas,
        viewport: Rect,
    ) {
        self.raster_with_images(list, glyphs, &NoImages, target, viewport);
    }

    /// Like [`Rasterizer::raster`], and `Item::Image` draws the bitmap `images` gives for its
    /// id (missing bitmaps draw nothing).
    pub fn raster_with_images(
        &mut self,
        list: &DisplayList,
        glyphs: &dyn GlyphSource,
        images: &dyn ImageSource,
        target: &mut Canvas,
        viewport: Rect,
    ) {
        let (w, rows) = usable(target);
        let canvas_box = IRect {
            x0: 0,
            y0: 0,
            x1: w as i32,
            y1: rows as i32,
        };
        let base = round_rect(&viewport).intersect(&canvas_box);
        if base.is_empty() {
            return;
        }
        let mut clips: Vec<IRect> = Vec::new();
        let mut ignored_pushes = 0usize;
        let mut clip = base;
        for item in list.items.iter().take(MAX_RASTER_ITEMS) {
            match item {
                Item::PushClip { rect } => {
                    if clips.len() < MAX_CLIP_DEPTH {
                        clips.push(clip);
                        clip = clip.intersect(&round_rect(rect));
                    } else {
                        ignored_pushes += 1;
                    }
                }
                Item::PopClip => {
                    if ignored_pushes > 0 {
                        ignored_pushes -= 1;
                    } else if let Some(prev) = clips.pop() {
                        clip = prev;
                    }
                }
                // Phase-3 placeholder (design §20.1): a scroll container clips but does not
                // shift yet; WP-L1 adds the offset.
                Item::PushScroll { clip: rect, .. } => {
                    if clips.len() < MAX_CLIP_DEPTH {
                        clips.push(clip);
                        clip = clip.intersect(&round_rect(rect));
                    } else {
                        ignored_pushes += 1;
                    }
                }
                Item::PopScroll => {
                    if ignored_pushes > 0 {
                        ignored_pushes -= 1;
                    } else if let Some(prev) = clips.pop() {
                        clip = prev;
                    }
                }
                // Phase-3 placeholder: groups draw their content directly (WP-L1 adds
                // opacity).
                Item::PushStackingContext { .. } | Item::PopStackingContext => {}
                // Phase-3 design §7: the bitmap scaled into `dest` (nearest or bilinear, fixed
                // point), inside the current clip.
                Item::Image { image, dest } => {
                    if clip.is_empty() || ignored_pushes > 0 {
                        continue;
                    }
                    if let Some(px) = images.image(*image) {
                        crate::image::draw_image(target, &px, dest, clip);
                    }
                }
                _ if clip.is_empty() || ignored_pushes > 0 => {}
                Item::FillRect { rect, color }
                | Item::SelectionHighlight { rect, color }
                | Item::Caret { rect, color } => fill_rect(target, rect, *color, clip),
                Item::Border {
                    rect,
                    widths,
                    colors,
                } => self.border(target, rect, widths, colors, clip),
                Item::Glyphs {
                    font,
                    size_px,
                    color,
                    range,
                } => {
                    let Some(run) = list.glyphs.get(range.start as usize..range.end as usize)
                    else {
                        continue;
                    };
                    if !(size_px.is_finite() && *size_px > 0.0 && *size_px <= MAX_GLYPH_SIZE_PX) {
                        continue;
                    }
                    let size_64 = (size_px * 64.0).round() as i32;
                    self.glyph_run(target, glyphs, *font, size_64, *color, run, clip);
                }
            }
        }
    }

    fn border(
        &mut self,
        target: &mut Canvas,
        rect: &Rect,
        widths: &[i32; 4],
        colors: &[Rgba; 4],
        clip: IRect,
    ) {
        if rect.is_empty() {
            return;
        }
        // 1/64 px to 1/256 px.
        let s = |v: i64| v * 4;
        let (x0, y0) = (s(rect.x as i64), s(rect.y as i64));
        let (x1, y1) = (s(rect.right()), s(rect.bottom()));
        let wd: [i64; 4] = widths.map(|v| s(v.max(0) as i64));
        let ix0 = (x0 + wd[3]).min(x1);
        let ix1 = (x1 - wd[1]).max(ix0);
        let iy0 = (y0 + wd[0]).min(y1);
        let iy1 = (y1 - wd[2]).max(iy0);

        let drawn: Vec<usize> = (0..4).filter(|&i| widths[i] > 0).collect();
        let Some(&first) = drawn.first() else {
            return;
        };
        let same = drawn.iter().all(|&i| colors[i] == colors[first]);
        if same {
            // One ring: outer contour clockwise, inner counter-clockwise. No seams at corners.
            let l = &mut self.lines;
            l.clear();
            l.move_to(x0, y0);
            l.line_to(x1, y0);
            l.line_to(x1, y1);
            l.line_to(x0, y1);
            l.close();
            if ix0 < ix1 && iy0 < iy1 {
                l.move_to(ix0, iy0);
                l.line_to(ix0, iy1);
                l.line_to(ix1, iy1);
                l.line_to(ix1, iy0);
                l.close();
            }
            let src = premultiply(colors[first]);
            fill_lines(target, &self.lines.lines, src, clip, &mut self.scratch);
            return;
        }
        // Different colours: one trapezoid per side, mitred on the diagonals.
        let sides: [[(i64, i64); 4]; 4] = [
            [(x0, y0), (x1, y0), (ix1, iy0), (ix0, iy0)],
            [(x1, y0), (x1, y1), (ix1, iy1), (ix1, iy0)],
            [(x1, y1), (x0, y1), (ix0, iy1), (ix1, iy1)],
            [(x0, y1), (x0, y0), (ix0, iy0), (ix0, iy1)],
        ];
        for &i in &drawn {
            let [a, b, c, d] = sides[i];
            let l = &mut self.lines;
            l.clear();
            l.move_to(a.0, a.1);
            l.line_to(b.0, b.1);
            l.line_to(c.0, c.1);
            l.line_to(d.0, d.1);
            l.close();
            let src = premultiply(colors[i]);
            fill_lines(target, &self.lines.lines, src, clip, &mut self.scratch);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn glyph_run(
        &mut self,
        target: &mut Canvas,
        src: &dyn GlyphSource,
        font: FontId,
        size_64: i32,
        color: Rgba,
        run: &[GlyphInstance],
        clip: IRect,
    ) {
        if color.a == 0 || size_64 <= 0 {
            return;
        }
        let p = premultiply(color);
        // Quick reject: ink further than 3 em from the glyph origin is not expected.
        let margin = 3 * (size_64 as i64 / 64) + 2;
        for g in run {
            let (ix, iy, subpx) = place(g.x, g.y);
            if ix + margin < clip.x0 as i64
                || ix - margin >= clip.x1 as i64
                || iy + margin < clip.y0 as i64
                || iy - margin >= clip.y1 as i64
            {
                continue;
            }
            let key = GlyphKey {
                font,
                glyph: g.glyph,
                size_64,
                subpx,
            };
            if let Some(mask) = self.cache.get(&key) {
                blit_mask(target, mask, ix, iy, p, clip);
                continue;
            }
            let has_ink = glyph::glyph_lines(src, &key, &mut self.lines);
            let mask = if !has_ink {
                Some(GlyphMask::default())
            } else if self.cache.budget() == 0 {
                // No cache: always fill straight onto the canvas.
                None
            } else {
                glyph::rasterize_mask(&self.lines, &mut self.scratch)
            };
            match mask {
                Some(mask) => {
                    blit_mask(target, &mask, ix, iy, p, clip);
                    // A mask too large for the budget is dropped after drawing.
                    let _ = self.cache.insert(key, mask);
                }
                None => {
                    // Too large to cache: fill the outline straight onto the canvas.
                    let dx = ix << SUB_BITS;
                    let dy = iy << SUB_BITS;
                    for l in &mut self.lines.lines {
                        *l = Line {
                            x0: l.x0 + dx,
                            y0: l.y0 + dy,
                            x1: l.x1 + dx,
                            y1: l.y1 + dy,
                        };
                    }
                    fill_lines(target, &self.lines.lines, p, clip, &mut self.scratch);
                }
            }
        }
    }
}

/// Draws `list` with a fresh [`Rasterizer`] (no glyph cache kept between calls; prefer a
/// long-lived `Rasterizer` for repeated frames). See [`Rasterizer`] for the semantics.
pub fn raster(list: &DisplayList, glyphs: &dyn GlyphSource, target: &mut Canvas, viewport: Rect) {
    Rasterizer::new().raster(list, glyphs, target, viewport);
}

/// Rounds a 1/64 px rectangle to whole pixels (nearest edge).
pub(crate) fn round_rect(r: &Rect) -> IRect {
    let c = |v: i64| div_round(v, 64).clamp(i32::MIN as i64 / 2, i32::MAX as i64 / 2) as i32;
    if r.is_empty() {
        return IRect::default();
    }
    IRect {
        x0: c(r.x as i64),
        y0: c(r.y as i64),
        x1: c(r.right()),
        y1: c(r.bottom()),
    }
}

/// Fills `lines` with premultiplied `src` inside `clip`.
pub(crate) fn fill_lines(
    target: &mut Canvas,
    lines: &[Line],
    src: u32,
    clip: IRect,
    scratch: &mut Scratch,
) {
    let stride = target.width as usize;
    let pixels = &mut target.pixels;
    coverage::fill(lines, clip, scratch, |y, x0, row| {
        let start = y as usize * stride + x0 as usize;
        if let Some(dst) = pixels.get_mut(start..start + row.len()) {
            for (d, &c) in dst.iter_mut().zip(row) {
                if c != 0 {
                    *d = blend(*d, src, c as u32);
                }
            }
        }
    });
}

/// Source-over of a coverage mask in colour `src` at pixel origin `(ix, iy)`.
fn blit_mask(target: &mut Canvas, m: &GlyphMask, ix: i64, iy: i64, src: u32, clip: IRect) {
    if m.width == 0 {
        return;
    }
    let mb = mask_box(m, ix, iy);
    let r = mb.intersect(&clip);
    if r.is_empty() {
        return;
    }
    let stride = target.width as usize;
    let cols = (r.x1 - r.x0) as usize;
    let mx = (r.x0 - mb.x0) as usize;
    for y in r.y0..r.y1 {
        let my = (y - mb.y0) as usize;
        let start = y as usize * stride + r.x0 as usize;
        let (Some(dst), Some(cov)) = (
            target.pixels.get_mut(start..start + cols),
            m.data.get(my * m.width + mx..my * m.width + mx + cols),
        ) else {
            continue;
        };
        for (d, &c) in dst.iter_mut().zip(cov) {
            if c != 0 {
                *d = blend(*d, src, c as u32);
            }
        }
    }
}

/// Fills a rectangle with exact analytic coverage: each pixel gets
/// `round(255 * covered_area)` where the covered area is computed in 1/64 px units.
pub(crate) fn fill_rect(target: &mut Canvas, rect: &Rect, color: Rgba, clip: IRect) {
    if rect.is_empty() || color.a == 0 {
        return;
    }
    let (x0, y0, x1, y1) = (rect.x as i64, rect.y as i64, rect.right(), rect.bottom());
    let px = IRect {
        x0: x0
            .div_euclid(64)
            .clamp(i32::MIN as i64 / 2, i32::MAX as i64 / 2) as i32,
        y0: y0
            .div_euclid(64)
            .clamp(i32::MIN as i64 / 2, i32::MAX as i64 / 2) as i32,
        x1: (x1 + 63)
            .div_euclid(64)
            .clamp(i32::MIN as i64 / 2, i32::MAX as i64 / 2) as i32,
        y1: (y1 + 63)
            .div_euclid(64)
            .clamp(i32::MIN as i64 / 2, i32::MAX as i64 / 2) as i32,
    };
    let r = px.intersect(&clip);
    if r.is_empty() {
        return;
    }
    let src = premultiply(color);
    // Coverage (0..=64) of pixel `p` by the span `[a, b)`.
    let cov = |p: i32, a: i64, b: i64| -> i64 {
        let lo = (p as i64 * 64).max(a);
        let hi = (p as i64 * 64 + 64).min(b);
        (hi - lo).clamp(0, 64)
    };
    let stride = target.width as usize;
    let cols = (r.x1 - r.x0) as usize;
    let col_cov: Vec<i64> = (r.x0..r.x1).map(|x| cov(x, x0, x1)).collect();
    for y in r.y0..r.y1 {
        let cy = cov(y, y0, y1);
        let start = y as usize * stride + r.x0 as usize;
        let Some(dst) = target.pixels.get_mut(start..start + cols) else {
            continue;
        };
        for (d, &cx) in dst.iter_mut().zip(&col_cov) {
            let a = ((cx * cy * 255 + 2048) >> 12) as u32;
            if a != 0 {
                *d = blend(*d, src, a);
            }
        }
    }
}
