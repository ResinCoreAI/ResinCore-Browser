//! Glyph outlines in, cached anti-aliased masks out.

use std::collections::HashMap;

use patina_paint::FontId;

use crate::coverage::{self, IRect, Lines, Scratch, div_round};

/// Receives a glyph outline in font units, **y up** (TrueType convention). Contours are closed
/// implicitly on `move_to` and at the end. This is the receiving side of `patina-text`'s
/// `OutlineBuilder`, so `patina-gfx` does not depend on `patina-text` (§8.2).
pub trait OutlineSink {
    /// Starts a new contour at `(x, y)`.
    fn move_to(&mut self, x: i32, y: i32);
    /// Straight segment to `(x, y)`.
    fn line_to(&mut self, x: i32, y: i32);
    /// Quadratic Bézier with control point `(cx, cy)` to `(x, y)`.
    fn quad_to(&mut self, cx: i32, cy: i32, x: i32, y: i32);
    /// Closes the current contour.
    fn close(&mut self);
}

/// Supplies glyph outlines to the rasterizer (phase-2 design §8.2).
pub trait GlyphSource {
    /// Writes the outline of `glyph` in `font` to `out`. Returns false if the font or glyph is
    /// unknown (nothing is drawn).
    fn outline(&self, font: FontId, glyph: u16, out: &mut dyn OutlineSink) -> bool;
    /// Font units per em of `font` (0 means unknown: nothing is drawn).
    fn units_per_em(&self, font: FontId) -> u16;
}

/// A glyph source with no fonts (draws no glyphs).
#[derive(Clone, Copy, Debug, Default)]
pub struct NoGlyphs;

impl GlyphSource for NoGlyphs {
    fn outline(&self, _: FontId, _: u16, _: &mut dyn OutlineSink) -> bool {
        false
    }
    fn units_per_em(&self, _: FontId) -> u16 {
        0
    }
}

/// Horizontal subpixel positions per pixel (1/4 px steps).
pub const SUBPIXEL_STEPS: i32 = 4;
/// Default and largest glyph cache budget (phase-2 design §13).
pub const MAX_GLYPH_CACHE_BYTES: usize = 8 << 20;
/// Bookkeeping bytes counted per cache entry on top of its mask.
const ENTRY_OVERHEAD: usize = 64;
/// Masks larger than this many pixels are never cached; such glyphs are filled directly.
pub(crate) const MAX_MASK_PIXELS: u64 = 1 << 20;
/// Outline commands accepted per glyph; later ones are ignored.
const MAX_OUTLINE_COMMANDS: usize = 1 << 20;

/// Cache key: font, glyph, size in 1/64 px and horizontal subpixel step.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct GlyphKey {
    pub font: FontId,
    pub glyph: u16,
    pub size_64: i32,
    pub subpx: u8,
}

/// An 8-bit coverage mask placed relative to the glyph's pixel origin.
#[derive(Clone, Debug, Default)]
pub(crate) struct GlyphMask {
    pub left: i32,
    pub top: i32,
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

impl GlyphMask {
    fn cost(&self) -> usize {
        self.data.len() + ENTRY_OVERHEAD
    }
}

/// Scales font units to sub-pixel units: `x * size / upem`, y flipped, plus an offset.
struct ScaledSink<'a> {
    lines: &'a mut Lines,
    num: i64,
    den: i64,
    dx: i64,
    commands: usize,
}

impl ScaledSink<'_> {
    fn sx(&self, v: i32) -> i64 {
        div_round(v as i64 * self.num, self.den) + self.dx
    }
    fn sy(&self, v: i32) -> i64 {
        -div_round(v as i64 * self.num, self.den)
    }
    fn tick(&mut self) -> bool {
        self.commands += 1;
        self.commands <= MAX_OUTLINE_COMMANDS
    }
}

impl OutlineSink for ScaledSink<'_> {
    fn move_to(&mut self, x: i32, y: i32) {
        if self.tick() {
            let (x, y) = (self.sx(x), self.sy(y));
            self.lines.move_to(x, y);
        }
    }
    fn line_to(&mut self, x: i32, y: i32) {
        if self.tick() {
            let (x, y) = (self.sx(x), self.sy(y));
            self.lines.line_to(x, y);
        }
    }
    fn quad_to(&mut self, cx: i32, cy: i32, x: i32, y: i32) {
        if self.tick() {
            let (cx, cy, x, y) = (self.sx(cx), self.sy(cy), self.sx(x), self.sy(y));
            self.lines.quad_to(cx, cy, x, y);
        }
    }
    fn close(&mut self) {
        if self.tick() {
            self.lines.close();
        }
    }
}

/// Flattens the outline for `key` into `lines`, in sub-pixel units relative to the glyph's
/// pixel origin (the subpixel step is already applied). Returns false if there is nothing to
/// draw.
pub(crate) fn glyph_lines(src: &dyn GlyphSource, key: &GlyphKey, lines: &mut Lines) -> bool {
    lines.clear();
    let upem = src.units_per_em(key.font);
    if upem == 0 || key.size_64 <= 0 {
        return false;
    }
    let mut sink = ScaledSink {
        lines,
        // size_64 / 64 px per em, 256 sub-pixel units per px.
        num: key.size_64 as i64 * 4,
        den: upem as i64,
        dx: key.subpx as i64 * (256 / SUBPIXEL_STEPS as i64),
        commands: 0,
    };
    if !src.outline(key.font, key.glyph, &mut sink) {
        lines.clear();
        return false;
    }
    lines.close();
    !lines.lines.is_empty()
}

/// Rasterizes `lines` into a mask over their bounding box, or returns `None` if the box is
/// larger than [`MAX_MASK_PIXELS`].
pub(crate) fn rasterize_mask(lines: &Lines, scratch: &mut Scratch) -> Option<GlyphMask> {
    let Some(bb) = lines.bounds() else {
        return Some(GlyphMask::default());
    };
    let w = (bb.x1 as i64 - bb.x0 as i64).max(0) as u64;
    let h = (bb.y1 as i64 - bb.y0 as i64).max(0) as u64;
    if w.saturating_mul(h) > MAX_MASK_PIXELS {
        return None;
    }
    let (w, h) = (w as usize, h as usize);
    let mut data = vec![0u8; w * h];
    coverage::fill(&lines.lines, bb, scratch, |y, x0, row| {
        let r = (y - bb.y0) as usize;
        let c = (x0 - bb.x0) as usize;
        if let Some(dst) = data.get_mut(r * w + c..r * w + c + row.len()) {
            dst.copy_from_slice(row);
        }
    });
    Some(GlyphMask {
        left: bb.x0,
        top: bb.y0,
        width: w,
        height: h,
        data,
    })
}

/// Rendered glyph masks with a byte budget and least-recently-used eviction. The cache never
/// changes pixels: a hit draws exactly what a miss would.
pub(crate) struct GlyphCache {
    map: HashMap<GlyphKey, (GlyphMask, u64)>,
    bytes: usize,
    budget: usize,
    tick: u64,
}

impl GlyphCache {
    pub(crate) fn new(budget: usize) -> Self {
        Self {
            map: HashMap::new(),
            bytes: 0,
            budget: budget.min(MAX_GLYPH_CACHE_BYTES),
            tick: 0,
        }
    }

    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    pub(crate) fn budget(&self) -> usize {
        self.budget
    }

    pub(crate) fn len(&self) -> usize {
        self.map.len()
    }

    pub(crate) fn clear(&mut self) {
        self.map.clear();
        self.bytes = 0;
    }

    pub(crate) fn get(&mut self, key: &GlyphKey) -> Option<&GlyphMask> {
        self.tick += 1;
        let tick = self.tick;
        self.map.get_mut(key).map(|e| {
            e.1 = tick;
            &e.0
        })
    }

    /// Stores `mask` if it fits the budget, evicting the least recently used entries first.
    /// Returns the mask back if it was not stored.
    pub(crate) fn insert(&mut self, key: GlyphKey, mask: GlyphMask) -> Option<GlyphMask> {
        let cost = mask.cost();
        if cost > self.budget {
            return Some(mask);
        }
        if self.bytes + cost > self.budget {
            // Evict down to 3/4 of the budget (minus the new entry) so eviction is amortized.
            let target = (self.budget / 4 * 3).saturating_sub(cost);
            let mut order: Vec<(u64, GlyphKey)> =
                self.map.iter().map(|(k, (_, t))| (*t, *k)).collect();
            order.sort_unstable_by_key(|(t, _)| *t);
            for (_, k) in order {
                if self.bytes <= target {
                    break;
                }
                if let Some((m, _)) = self.map.remove(&k) {
                    self.bytes -= m.cost();
                }
            }
        }
        self.tick += 1;
        self.bytes += cost;
        if let Some((old, _)) = self.map.insert(key, (mask, self.tick)) {
            self.bytes -= old.cost();
        }
        None
    }
}

/// Pixel origin and subpixel step for a glyph at `(x, y)` in 1/64 px: x is quantized to
/// [`SUBPIXEL_STEPS`] steps per pixel, y is rounded to whole pixels (no vertical subpixel).
pub(crate) fn place(x: i32, y: i32) -> (i64, i64, u8) {
    let step = 64 / SUBPIXEL_STEPS as i64;
    let q = div_round(x as i64, step);
    let ix = q.div_euclid(SUBPIXEL_STEPS as i64);
    let sub = q.rem_euclid(SUBPIXEL_STEPS as i64) as u8;
    let iy = div_round(y as i64, 64);
    (ix, iy, sub)
}

/// The pixel box of a mask placed at pixel origin `(ix, iy)`.
pub(crate) fn mask_box(m: &GlyphMask, ix: i64, iy: i64) -> IRect {
    let clamp = |v: i64| v.clamp(i32::MIN as i64 / 2, i32::MAX as i64 / 2) as i32;
    let x0 = ix + m.left as i64;
    let y0 = iy + m.top as i64;
    IRect {
        x0: clamp(x0),
        y0: clamp(y0),
        x1: clamp(x0 + m.width as i64),
        y1: clamp(y0 + m.height as i64),
    }
}
