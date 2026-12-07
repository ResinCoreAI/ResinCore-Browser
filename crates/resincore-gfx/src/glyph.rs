//! Glyph outlines in, cached anti-aliased masks out.

use std::collections::HashMap;

use resincore_paint::FontId;

use crate::coverage::{self, COORD_MAX, IRect, Lines, Scratch, div_round};

/// Receives a glyph outline in font units, **y up** (TrueType convention). Contours are closed
/// implicitly on `move_to` and at the end. This is the receiving side of `resincore-text`'s
/// `OutlineBuilder`, so `resincore-gfx` does not depend on `resincore-text` (§8.2).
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
    /// Synthetic bold/italic to apply when drawing `font` (default: none). The font set
    /// encodes the request in the font id (`resincore_text::FontId` synthesis bits).
    fn synthesis(&self, _font: FontId) -> Synthesis {
        Synthesis::NONE
    }
}

/// Synthetic faces (phase-3 design §1, §23 item 10): drawn from the regular outline with
/// integer math only, so every OS produces the same mask.
///
/// - **Bold:** the outline is offset outwards by [`embolden_strength`] on every side
///   (the FreeType `FT_Outline_EmboldenXY` construction on the control polygon, in 1/256 px
///   integers), so stems and bars both get `em / 24` thicker. Advances are unchanged.
/// - **Italic:** the outline is sheared by a fixed 1/4 (about 14 degrees) about the baseline:
///   `x += y_up / 4`, applied after emboldening.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Synthesis {
    /// Embolden the outline.
    pub bold: bool,
    /// Shear the outline.
    pub italic: bool,
}

impl Synthesis {
    /// No synthesis.
    pub const NONE: Synthesis = Synthesis {
        bold: false,
        italic: false,
    };
}

/// Outward offset of a synthetic bold outline on each side, in 1/256 px, for a font size of
/// `size_64` (1/64 px): `em / 48`, so the total growth is `em / 24`.
pub fn embolden_strength(size_64: i32) -> i64 {
    i64::from(size_64.max(0)) * 4 / 48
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
    // size_64 / 64 px per em, 256 sub-pixel units per px.
    let num = key.size_64 as i64 * 4;
    let den = upem as i64;
    let dx = key.subpx as i64 * (256 / SUBPIXEL_STEPS as i64);
    let syn = src.synthesis(key.font);
    if syn != Synthesis::NONE {
        let mut c = Contours {
            num,
            den,
            dx,
            ..Contours::default()
        };
        if !src.outline(key.font, key.glyph, &mut c) {
            return false;
        }
        c.end_contour();
        if syn.bold {
            embolden(&mut c.pts, &c.ends, embolden_strength(key.size_64));
        }
        if syn.italic {
            for p in &mut c.pts {
                // y is down here: shear the part above the baseline (y < 0) to the right.
                p.x = clamp_coord(p.x + div_round(-p.y, 4));
            }
        }
        c.replay(lines);
        lines.close();
        return !lines.lines.is_empty();
    }
    let mut sink = ScaledSink {
        lines,
        num,
        den,
        dx,
        commands: 0,
    };
    if !src.outline(key.font, key.glyph, &mut sink) {
        lines.clear();
        return false;
    }
    lines.close();
    !lines.lines.is_empty()
}

/// One outline point in sub-pixel units (y down) and whether it is on the curve.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pt {
    x: i64,
    y: i64,
    on: bool,
}

fn clamp_coord(v: i64) -> i64 {
    v.clamp(-COORD_MAX, COORD_MAX)
}

/// Collects a scaled outline as contours of points, for synthesis.
#[derive(Default)]
struct Contours {
    pts: Vec<Pt>,
    /// End (exclusive) of each contour in `pts`.
    ends: Vec<usize>,
    num: i64,
    den: i64,
    dx: i64,
    commands: usize,
}

impl Contours {
    fn point(&mut self, x: i32, y: i32, on: bool) {
        let x = clamp_coord(div_round(x as i64 * self.num, self.den) + self.dx);
        let y = clamp_coord(-div_round(y as i64 * self.num, self.den));
        self.pts.push(Pt { x, y, on });
    }

    fn tick(&mut self) -> bool {
        self.commands += 1;
        self.commands <= MAX_OUTLINE_COMMANDS
    }

    fn end_contour(&mut self) {
        let start = self.ends.last().copied().unwrap_or(0);
        if self.pts.len() > start {
            self.ends.push(self.pts.len());
        }
    }

    /// Draws the contours into `lines`: an on-curve point is a line end, an off-curve point
    /// is the control point of a quadratic to the next point.
    fn replay(&self, lines: &mut Lines) {
        let mut start = 0;
        for &end in &self.ends {
            let c = self.pts.get(start..end).unwrap_or(&[]);
            start = end;
            let Some(first) = c.first() else { continue };
            lines.move_to(first.x, first.y);
            let mut i = 1;
            while let Some(&p) = c.get(i) {
                match (p.on, c.get(i + 1)) {
                    (false, Some(q)) => {
                        lines.quad_to(p.x, p.y, q.x, q.y);
                        i += 2;
                    }
                    (false, None) => {
                        lines.quad_to(p.x, p.y, first.x, first.y);
                        i += 1;
                    }
                    (true, _) => {
                        lines.line_to(p.x, p.y);
                        i += 1;
                    }
                }
            }
            lines.close();
        }
    }
}

impl OutlineSink for Contours {
    fn move_to(&mut self, x: i32, y: i32) {
        if self.tick() {
            self.end_contour();
            self.point(x, y, true);
        }
    }
    fn line_to(&mut self, x: i32, y: i32) {
        if self.tick() {
            self.point(x, y, true);
        }
    }
    fn quad_to(&mut self, cx: i32, cy: i32, x: i32, y: i32) {
        if self.tick() {
            self.point(cx, cy, false);
            self.point(x, y, true);
        }
    }
    fn close(&mut self) {
        if self.tick() {
            self.end_contour();
        }
    }
}

/// 16.16 fixed-point one.
const FIX_ONE: i64 = 1 << 16;

/// `v / |v|` in 16.16 and `|v|` (integer square root), or `None` for a zero vector.
fn unit(x: i64, y: i64) -> Option<(i64, i64, i64)> {
    let len = (x * x + y * y).isqrt();
    (len > 0).then(|| {
        (
            div_round(x * FIX_ONE, len),
            div_round(y * FIX_ONE, len),
            len,
        )
    })
}

/// Offsets every contour of `pts` outwards by `h` sub-pixel units (synthetic bold).
///
/// Integer port of FreeType's `FT_Outline_EmboldenXY` on the control polygon, centred (the
/// outline grows by `h` on every side): each vertex moves along the bisector of its two edges'
/// outward normals by `h / cos(angle / 2)`, limited where an edge is shorter than the shift,
/// and not at all at turns sharper than about 160 degrees. Outward is decided by the sign of
/// the whole outline's area, so counters (inner contours) shrink. Consecutive equal points
/// move together. Coordinates are within `±COORD_MAX` (2^28), so every product fits in `i64`.
fn embolden(pts: &mut [Pt], ends: &[usize], h: i64) {
    if h <= 0 {
        return;
    }
    // Signed area (shoelace, doubled) of all contours: its sign says which side is outside.
    let mut area: i128 = 0;
    let mut start = 0;
    for &end in ends {
        let c = pts.get(start..end).unwrap_or(&[]);
        start = end;
        for (i, p) in c.iter().enumerate() {
            let q = c.get(i + 1).or(c.first()).copied().unwrap_or(*p);
            area += i128::from(p.x) * i128::from(q.y) - i128::from(q.x) * i128::from(p.y);
        }
    }
    if area == 0 {
        return;
    }
    let sign: i64 = if area > 0 { 1 } else { -1 };
    let mut verts: Vec<(i64, i64)> = Vec::new();
    let mut vertex_of: Vec<usize> = Vec::new();
    let mut shifts: Vec<(i64, i64)> = Vec::new();
    let mut start = 0;
    for &end in ends {
        let Some(c) = pts.get_mut(start..end) else {
            break;
        };
        start = end;
        // Distinct consecutive vertices; `vertex_of[i]` is the vertex of point `i`.
        verts.clear();
        vertex_of.clear();
        for p in c.iter() {
            if verts.last() != Some(&(p.x, p.y)) {
                verts.push((p.x, p.y));
            }
            vertex_of.push(verts.len() - 1);
        }
        if verts.len() > 1 && verts.first() == verts.last() {
            verts.pop();
            let last = verts.len();
            for v in &mut vertex_of {
                if *v == last {
                    *v = 0;
                }
            }
        }
        let m = verts.len();
        if m < 3 {
            continue;
        }
        shifts.clear();
        for k in 0..m {
            let (px, py) = verts[(k + m - 1) % m];
            let (cx, cy) = verts[k];
            let (nx, ny) = verts[(k + 1) % m];
            let (Some((ix, iy, l_in)), Some((ox, oy, l_out))) =
                (unit(cx - px, cy - py), unit(nx - cx, ny - cy))
            else {
                shifts.push((0, 0));
                continue;
            };
            // Cosine of the turn, 16.16.
            let d = div_round(ix * ox + iy * oy, FIX_ONE);
            if d <= -0xF000 {
                shifts.push((0, 0));
                continue;
            }
            let d = d + FIX_ONE;
            // Sum of the two outward unit normals, 16.16.
            let (sx, sy) = if sign > 0 {
                (iy + oy, -(ix + ox))
            } else {
                (-(iy + oy), ix + ox)
            };
            // Sine of the turn towards the outside (positive at reflex corners), 16.16.
            let q = sign * div_round(ox * iy - oy * ix, FIX_ONE);
            let l = l_in.min(l_out);
            let (mul, div) = if h * q <= l * d { (h, d) } else { (l, q) };
            shifts.push((div_round(sx * mul, div), div_round(sy * mul, div)));
        }
        for (p, &v) in c.iter_mut().zip(&vertex_of) {
            let (sx, sy) = shifts.get(v).copied().unwrap_or((0, 0));
            p.x = clamp_coord(p.x + sx);
            p.y = clamp_coord(p.y + sy);
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Test glyphs, 1000 units per em, TrueType orientation (outer contours clockwise, y up).
    /// Font 0 draws them plain; bit 0 of the font id asks for bold, bit 1 for italic.
    /// Glyph 0: a 1000 x 1000 square. Glyph 1: a ring (square with a square hole) and a
    /// quadratic bowl. Glyph 2: degenerate contours (a point, a doubled segment, repeats).
    struct TestGlyphs;

    impl GlyphSource for TestGlyphs {
        fn outline(&self, _: FontId, glyph: u16, out: &mut dyn OutlineSink) -> bool {
            match glyph {
                0 => {
                    out.move_to(0, 0);
                    out.line_to(0, 1000);
                    out.line_to(1000, 1000);
                    out.line_to(1000, 0);
                    out.close();
                }
                1 => {
                    out.move_to(0, 0);
                    out.line_to(0, 700);
                    out.line_to(600, 700);
                    out.line_to(600, 0);
                    out.close();
                    // Hole: counter-clockwise.
                    out.move_to(150, 150);
                    out.line_to(450, 150);
                    out.line_to(450, 550);
                    out.line_to(150, 550);
                    out.close();
                    // Bowl below the baseline with a curve.
                    out.move_to(700, 0);
                    out.quad_to(850, 300, 1000, 0);
                    out.line_to(1000, -200);
                    out.quad_to(850, -100, 700, -200);
                    out.close();
                }
                2 => {
                    out.move_to(10, 10);
                    out.close();
                    out.move_to(0, 0);
                    out.line_to(500, 500);
                    out.line_to(0, 0);
                    out.close();
                    out.move_to(0, 0);
                    out.line_to(0, 0);
                    out.line_to(0, 500);
                    out.line_to(0, 500);
                    out.line_to(500, 500);
                    out.line_to(500, 0);
                    out.line_to(0, 0);
                    out.close();
                }
                _ => return false,
            }
            true
        }
        fn units_per_em(&self, _: FontId) -> u16 {
            1000
        }
        fn synthesis(&self, font: FontId) -> Synthesis {
            Synthesis {
                bold: font.0 & 1 != 0,
                italic: font.0 & 2 != 0,
            }
        }
    }

    fn key(font: u32, glyph: u16, size_64: i32, subpx: u8) -> GlyphKey {
        GlyphKey {
            font: FontId(font),
            glyph,
            size_64,
            subpx,
        }
    }

    /// The flattened outline's segments (sub-pixel units).
    fn lines_of(font: u32, glyph: u16, size_64: i32, subpx: u8) -> Vec<(i64, i64, i64, i64)> {
        let mut lines = Lines::default();
        glyph_lines(&TestGlyphs, &key(font, glyph, size_64, subpx), &mut lines);
        lines
            .lines
            .iter()
            .map(|l| (l.x0, l.y0, l.x1, l.y1))
            .collect()
    }

    fn mask_hash(font: u32, glyph: u16, size_64: i32, subpx: u8) -> u64 {
        let mut lines = Lines::default();
        glyph_lines(&TestGlyphs, &key(font, glyph, size_64, subpx), &mut lines);
        let m = rasterize_mask(&lines, &mut Scratch::default()).unwrap();
        // FNV-1a over the placement and the coverage bytes.
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let head = [m.left, m.top, m.width as i32, m.height as i32];
        for b in head.iter().flat_map(|v| v.to_le_bytes()).chain(m.data) {
            h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
        h
    }

    #[test]
    fn plain_glyphs_are_unchanged_by_the_synthesis_path() {
        // A source whose synthesis is NONE takes the direct path; the collect-and-replay path
        // must give the same segments when nothing is applied.
        let mut c = Contours {
            num: 1024 * 4,
            den: 1000,
            dx: 64,
            ..Contours::default()
        };
        assert!(TestGlyphs.outline(FontId(0), 1, &mut c));
        c.end_contour();
        let mut replayed = Lines::default();
        c.replay(&mut replayed);
        replayed.close();
        let replayed: Vec<_> = replayed
            .lines
            .iter()
            .map(|l| (l.x0, l.y0, l.x1, l.y1))
            .collect();
        assert_eq!(replayed, lines_of(0, 1, 1024, 1));
    }

    #[test]
    fn bold_square_grows_by_the_strength_on_every_side() {
        // 16 px: the square is 4096 sub-pixel units; h = 1024 * 4 / 48 = 85.
        let h = embolden_strength(1024);
        assert_eq!(h, 85);
        let bounds = |v: &[(i64, i64, i64, i64)]| {
            let xs = v.iter().flat_map(|l| [l.0, l.2]);
            let ys = v.iter().flat_map(|l| [l.1, l.3]);
            (
                xs.clone().min().unwrap(),
                ys.clone().min().unwrap(),
                xs.max().unwrap(),
                ys.max().unwrap(),
            )
        };
        assert_eq!(bounds(&lines_of(0, 0, 1024, 0)), (0, -4096, 4096, 0));
        assert_eq!(
            bounds(&lines_of(1, 0, 1024, 0)),
            (-h, -4096 - h, 4096 + h, h)
        );
        // Counter-clockwise input (opposite orientation) grows the same way.
        let mut pts: Vec<Pt> = [(0, 0), (100, 0), (100, 100), (0, 100)]
            .iter()
            .map(|&(x, y)| Pt { x, y, on: true })
            .collect();
        embolden(&mut pts, &[4], 10);
        let got: Vec<(i64, i64)> = pts.iter().map(|p| (p.x, p.y)).collect();
        assert_eq!(got, vec![(-10, -10), (110, -10), (110, 110), (-10, 110)]);
    }

    #[test]
    fn bold_shrinks_holes() {
        // Outer clockwise (y down here after the flip it is counter-clockwise; either way the
        // global area decides), hole the other way.
        let mut pts: Vec<Pt> = [
            (0, 0),
            (0, 300),
            (300, 300),
            (300, 0),
            (100, 100),
            (200, 100),
            (200, 200),
            (100, 200),
        ]
        .iter()
        .map(|&(x, y)| Pt { x, y, on: true })
        .collect();
        embolden(&mut pts, &[4, 8], 10);
        let got: Vec<(i64, i64)> = pts.iter().map(|p| (p.x, p.y)).collect();
        assert_eq!(
            got,
            vec![
                (-10, -10),
                (-10, 310),
                (310, 310),
                (310, -10),
                (110, 110),
                (190, 110),
                (190, 190),
                (110, 190)
            ]
        );
    }

    #[test]
    fn italic_shears_by_a_quarter_about_the_baseline() {
        // The square's top edge (y = -4096 sub-pixel units) moves right by 1024; the baseline
        // stays.
        let v = lines_of(2, 0, 1024, 0);
        let xs_at = |y: i64| -> Vec<i64> {
            let mut xs: Vec<i64> = v
                .iter()
                .flat_map(|l| [(l.0, l.1), (l.2, l.3)])
                .filter(|p| p.1 == y)
                .map(|p| p.0)
                .collect();
            xs.sort_unstable();
            xs.dedup();
            xs
        };
        assert_eq!(xs_at(0), vec![0, 4096]);
        assert_eq!(xs_at(-4096), vec![1024, 5120]);
    }

    #[test]
    fn degenerate_outlines_do_not_panic() {
        for font in 0..4 {
            for size in [0, 1, 64, 1024, 1 << 20] {
                let mut lines = Lines::default();
                glyph_lines(&TestGlyphs, &key(font, 2, size, 3), &mut lines);
                glyph_lines(&TestGlyphs, &key(font, 9, size, 3), &mut lines);
            }
        }
        // Zero area, a single point, empty input.
        let mut pts = vec![
            Pt {
                x: 5,
                y: 5,
                on: true
            };
            3
        ];
        embolden(&mut pts, &[3], 100);
        assert!(pts.iter().all(|p| (p.x, p.y) == (5, 5)));
        embolden(&mut [], &[], 100);
        embolden(&mut pts, &[2, 99], 100);
    }

    /// Fixed expected hashes of rendered masks: the synthesis is integer-only, so these are
    /// the same on every OS and build profile (pinned on Windows x86_64; CI checks Linux and
    /// macOS).
    #[test]
    fn synthetic_masks_have_fixed_hashes() {
        let mut got = Vec::new();
        for (font, glyph, size, subpx) in [
            (0, 1, 1024, 0),
            (1, 1, 1024, 0),
            (2, 1, 1024, 0),
            (3, 1, 1024, 0),
            (1, 1, 760, 3),
            (3, 1, 760, 3),
            (3, 0, 2048, 1),
        ] {
            got.push(mask_hash(font, glyph, size, subpx));
        }
        assert_eq!(got, EXPECTED_MASK_HASHES, "{got:#018x?}");
    }

    const EXPECTED_MASK_HASHES: [u64; 7] = [
        0x1ae2_c82a_f753_f282,
        0x3c1d_3fd2_cc42_d278,
        0xb574_000f_060f_39a2,
        0x6b70_8780_ab2d_4e06,
        0x627d_2bea_9878_0483,
        0xc6ed_c817_f606_157a,
        0x2caa_d62f_1768_53fc,
    ];
}
