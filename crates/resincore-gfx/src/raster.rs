//! Display list to pixels.

use resincore_paint::{DisplayList, FontId, GlyphInstance, Item, MAX_GLYPH_SIZE_PX, Rect, Rgba};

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
        let mut groups = Groups::new(base);
        for item in list.items.iter().take(MAX_RASTER_ITEMS) {
            if groups.structure(item, &mut *target) {
                continue;
            }
            let ignored_pushes = groups.ignored;
            let off = groups.offset();
            let (target, clip) = match groups.layers.last_mut() {
                Some(l) => {
                    let c = groups.clip;
                    (
                        &mut l.canvas,
                        IRect {
                            x0: c.x0 - l.x,
                            y0: c.y0 - l.y,
                            x1: c.x1 - l.x,
                            y1: c.y1 - l.y,
                        },
                    )
                }
                None => (&mut *target, groups.clip),
            };
            // Scroll containers and layers move what they contain: shift the item first.
            let shifted;
            let item = if off != (0, 0) {
                shifted = shift_item(item, off);
                &shifted
            } else {
                item
            };
            match item {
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
                Item::FillRounded { rect, radii, color } => crate::decor::fill_rounded(
                    target,
                    rect,
                    radii,
                    *color,
                    clip,
                    &mut self.lines,
                    &mut self.scratch,
                ),
                Item::Gradient {
                    rect,
                    radii,
                    gradient,
                } => crate::decor::fill_gradient(
                    target,
                    rect,
                    radii,
                    gradient,
                    clip,
                    &mut self.lines,
                    &mut self.scratch,
                ),
                Item::RoundedBorder {
                    rect,
                    radii,
                    widths,
                    colors,
                } => crate::decor::rounded_border(
                    target,
                    rect,
                    radii,
                    widths,
                    colors,
                    clip,
                    &mut self.lines,
                    &mut self.scratch,
                ),
                Item::Shadow {
                    shape,
                    radii,
                    blur,
                    color,
                    border_box,
                    box_radii,
                    inset,
                } => crate::decor::shadow(
                    target,
                    shape,
                    radii,
                    *blur,
                    *color,
                    border_box,
                    box_radii,
                    *inset,
                    clip,
                    &mut self.lines,
                    &mut self.scratch,
                ),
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
                    self.glyph_run(target, glyphs, *font, size_64, *color, run, clip, off);
                }
                // Handled by `Groups::structure`.
                Item::PushClip { .. }
                | Item::PopClip
                | Item::PushScroll { .. }
                | Item::PopScroll
                | Item::PushStackingContext { .. }
                | Item::PushTransform { .. }
                | Item::PopStackingContext => {}
            }
        }
        // An unclosed group still shows its content.
        while groups.close_layer(target) {}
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
        off: (i32, i32),
    ) {
        if color.a == 0 || size_64 <= 0 {
            return;
        }
        let p = premultiply(color);
        // Quick reject: ink further than 3 em from the glyph origin is not expected.
        let margin = 3 * (size_64 as i64 / 64) + 2;
        for g in run {
            let (ix, iy, subpx) = place(g.x.saturating_add(off.0), g.y.saturating_add(off.1));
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

/// Most nested opacity layers (phase-3 design §6.2). A deeper group draws its content straight
/// onto its parent, without the group opacity.
pub const MAX_LAYERS: usize = 16;

/// Most bytes all open opacity layers hold together (256 MiB). A group whose layer would not
/// fit draws its content straight onto its parent, without the group opacity.
pub const MAX_LAYER_BYTES: usize = 256 << 20;

/// An offscreen layer of an opacity group: pixels `x..x + width`, `y..y + height` of the
/// target, transparent at first.
struct Layer {
    canvas: Canvas,
    x: i32,
    y: i32,
    opacity: u8,
    /// A 3D-transform layer: the homography (frame px) it is warped by when it closes.
    warp: Option<Box<[f64; 9]>>,
}

/// What a push saved.
enum Entry {
    /// `PushClip` or `PushScroll`: the clip and scroll offset before it.
    Clip { clip: IRect, offset: (i64, i64) },
    /// `PushStackingContext`: the clip before it and whether it opened a layer.
    Group { clip: IRect, layer: bool },
}

/// Clip, scroll offset and opacity-layer state of one `raster` call. The clip is in target
/// pixels; the scroll offset (1/64 px) is added to every item inside a scroll container.
struct Groups {
    clip: IRect,
    scroll: (i64, i64),
    stack: Vec<Entry>,
    clip_levels: usize,
    group_levels: usize,
    /// Pushes past a depth limit: their content is not drawn.
    ignored: usize,
    layers: Vec<Layer>,
    bytes: usize,
}

impl Groups {
    fn new(base: IRect) -> Groups {
        Groups {
            clip: base,
            scroll: (0, 0),
            stack: Vec::new(),
            clip_levels: 0,
            group_levels: 0,
            ignored: 0,
            layers: Vec::new(),
            bytes: 0,
        }
    }

    /// The shift for drawing items into the current target (the scroll offset, and the
    /// innermost layer's origin).
    fn offset(&self) -> (i32, i32) {
        let (lx, ly) = self
            .layers
            .last()
            .map_or((0, 0), |l| (i64::from(l.x) * 64, i64::from(l.y) * 64));
        let c = |v: i64| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        (c(self.scroll.0 - lx), c(self.scroll.1 - ly))
    }

    fn push_clip(&mut self, rect: &Rect) {
        if self.ignored > 0 || self.clip_levels >= MAX_CLIP_DEPTH {
            self.ignored += 1;
            return;
        }
        self.stack.push(Entry::Clip {
            clip: self.clip,
            offset: self.scroll,
        });
        self.clip_levels += 1;
        let c = |v: i64| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        let moved = Rect {
            x: c(i64::from(rect.x) + self.scroll.0),
            y: c(i64::from(rect.y) + self.scroll.1),
            width: rect.width,
            height: rect.height,
        };
        self.clip = self.clip.intersect(&round_rect(&moved));
    }

    fn pop_clip(&mut self) {
        if self.ignored > 0 {
            self.ignored -= 1;
        } else if let Some(Entry::Clip { clip, offset }) = self.stack.last() {
            self.clip = *clip;
            self.scroll = *offset;
            self.stack.pop();
            self.clip_levels -= 1;
        }
    }

    /// Handles clip, scroll and group items; false for drawing items.
    fn structure(&mut self, item: &Item, target: &mut Canvas) -> bool {
        match item {
            Item::PushClip { rect } => self.push_clip(rect),
            Item::PushScroll { clip, offset } => {
                let ignored = self.ignored > 0 || self.clip_levels >= MAX_CLIP_DEPTH;
                self.push_clip(clip);
                if !ignored {
                    self.scroll.0 -= i64::from(offset[0].max(0));
                    self.scroll.1 -= i64::from(offset[1].max(0));
                }
            }
            Item::PopClip | Item::PopScroll => self.pop_clip(),
            Item::PushStackingContext { opacity } => self.push_group(*opacity),
            Item::PushTransform { warp } => self.push_transform(warp),
            Item::PopStackingContext => {
                if self.ignored > 0 {
                    self.ignored -= 1;
                } else if matches!(self.stack.last(), Some(Entry::Group { .. })) {
                    self.close_layer(target);
                }
            }
            _ => return false,
        }
        true
    }

    fn push_group(&mut self, opacity: u8) {
        if self.ignored > 0 || self.group_levels >= MAX_CLIP_DEPTH {
            self.ignored += 1;
            return;
        }
        let saved = self.clip;
        self.group_levels += 1;
        if opacity == 0 {
            // Nothing inside shows.
            self.stack.push(Entry::Group {
                clip: saved,
                layer: false,
            });
            self.clip = IRect::default();
            return;
        }
        let c = self.clip;
        let (w, h) = (
            i64::from(c.x1) - i64::from(c.x0),
            i64::from(c.y1) - i64::from(c.y0),
        );
        let bytes = (w.max(0) as usize)
            .saturating_mul(h.max(0) as usize)
            .saturating_mul(4);
        let layer = opacity < 255
            && !c.is_empty()
            && self.layers.len() < MAX_LAYERS
            && self.bytes.saturating_add(bytes) <= MAX_LAYER_BYTES;
        let canvas = if layer {
            Canvas::new(w as u32, h as u32).ok()
        } else {
            None
        };
        let opened = canvas.is_some();
        if let Some(canvas) = canvas {
            self.bytes += bytes;
            self.layers.push(Layer {
                canvas,
                x: c.x0,
                y: c.y0,
                opacity,
                warp: None,
            });
        }
        self.stack.push(Entry::Group {
            clip: saved,
            layer: opened,
        });
    }

    /// Opens a 3D-transform group: its content goes into a layer over the part of
    /// `warp.bounds` that lands inside the clip, warped onto the layer below when it closes.
    /// Without room for the layer the content is drawn flat; with a singular matrix or
    /// nothing in the clip it is not drawn.
    fn push_transform(&mut self, warp: &resincore_paint::Warp) {
        if self.ignored > 0 || self.group_levels >= MAX_CLIP_DEPTH {
            self.ignored += 1;
            return;
        }
        let saved = self.clip;
        self.group_levels += 1;
        // Items inside are moved by the scroll offset: so is the warp.
        let px = |v: i64| v as f64 / 64.0;
        let m = crate::warp::conjugate(&warp.matrix, px(self.scroll.0), px(self.scroll.1));
        let c = |v: i64| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        let b = &warp.bounds;
        let bounds = IRect {
            x0: c((i64::from(b.x) + self.scroll.0).div_euclid(64)),
            y0: c((i64::from(b.y) + self.scroll.1).div_euclid(64)),
            x1: c((b.right() + self.scroll.0 + 63).div_euclid(64)),
            y1: c((b.bottom() + self.scroll.1 + 63).div_euclid(64)),
        };
        let area = crate::warp::invert(&m).map(|inv| {
            let src = match crate::warp::inverse_box(&m, &inv, &saved) {
                Some(r) => bounds.intersect(&r),
                None => bounds,
            };
            let shown = crate::warp::forward_box(&m, &src).intersect(&saved);
            (src, shown)
        });
        let visible = area.filter(|(s, d)| !s.is_empty() && !d.is_empty() && warp.opacity > 0);
        let Some((src, _)) = visible else {
            // Nothing of it shows.
            self.stack.push(Entry::Group {
                clip: saved,
                layer: false,
            });
            self.clip = IRect::default();
            return;
        };
        let (w, h) = (
            i64::from(src.x1) - i64::from(src.x0),
            i64::from(src.y1) - i64::from(src.y0),
        );
        let bytes = (w as usize).saturating_mul(h as usize).saturating_mul(4);
        let fits = self.layers.len() < MAX_LAYERS
            && self.bytes.saturating_add(bytes) <= MAX_LAYER_BYTES
            && w <= i64::from(crate::canvas::MAX_CANVAS_SIDE)
            && h <= i64::from(crate::canvas::MAX_CANVAS_SIDE);
        let canvas = if fits {
            Canvas::new(w as u32, h as u32).ok()
        } else {
            None
        };
        let Some(canvas) = canvas else {
            // No room for a layer: the content is drawn flat.
            self.stack.push(Entry::Group {
                clip: saved,
                layer: false,
            });
            return;
        };
        self.bytes += bytes;
        self.layers.push(Layer {
            canvas,
            x: src.x0,
            y: src.y0,
            opacity: warp.opacity,
            warp: Some(Box::new(m)),
        });
        self.stack.push(Entry::Group {
            clip: saved,
            layer: true,
        });
        // Inside, the frame is the flat content's: only the layer's area is drawn.
        self.clip = src;
    }

    /// Pops the innermost entry (composing its layer onto the one below); false when none is
    /// open.
    fn close_layer(&mut self, target: &mut Canvas) -> bool {
        let Some(entry) = self.stack.pop() else {
            return false;
        };
        match entry {
            Entry::Clip { clip, offset } => {
                self.clip = clip;
                self.scroll = offset;
                self.clip_levels -= 1;
            }
            Entry::Group { clip, layer } => {
                self.clip = clip;
                self.group_levels -= 1;
                if layer {
                    if let Some(l) = self.layers.pop() {
                        self.bytes = self.bytes.saturating_sub(l.canvas.pixels.len() * 4);
                        let (dst, px, py) = match self.layers.last_mut() {
                            Some(parent) => (&mut parent.canvas, parent.x, parent.y),
                            None => (&mut *target, 0, 0),
                        };
                        match &l.warp {
                            Some(m) => crate::warp::compose(
                                dst, px, py, &l.canvas, l.x, l.y, m, l.opacity, clip,
                            ),
                            None => compose(dst, px, py, &l),
                        }
                    }
                }
            }
        }
        true
    }
}

/// Source-over of layer `l` with its opacity onto `dst`, whose pixel (0, 0) is target pixel
/// (`dx`, `dy`).
fn compose(dst: &mut Canvas, dx: i32, dy: i32, l: &Layer) {
    let (w, rows) = usable(dst);
    let lw = l.canvas.width as usize;
    let a = u32::from(l.opacity);
    for (row, src) in l.canvas.pixels.chunks(lw.max(1)).enumerate() {
        let y = i64::from(l.y) - i64::from(dy) + row as i64;
        if y < 0 || y >= rows as i64 {
            continue;
        }
        let x0 = i64::from(l.x) - i64::from(dx);
        let start = x0.max(0);
        let end = (x0 + lw as i64).min(w as i64);
        if start >= end {
            continue;
        }
        let base = y as usize * dst.width as usize;
        let (Some(d), Some(s)) = (
            dst.pixels
                .get_mut(base + start as usize..base + end as usize),
            src.get((start - x0) as usize..(end - x0) as usize),
        ) else {
            continue;
        };
        for (d, &s) in d.iter_mut().zip(s) {
            if s != 0 {
                *d = blend(*d, s, a);
            }
        }
    }
}

/// `item` moved by `off` (1/64 px). Glyph positions are moved when they are drawn.
fn shift_item(item: &Item, off: (i32, i32)) -> Item {
    let mv = |r: &Rect| Rect {
        x: r.x.saturating_add(off.0),
        y: r.y.saturating_add(off.1),
        width: r.width,
        height: r.height,
    };
    match item {
        Item::FillRect { rect, color } => Item::FillRect {
            rect: mv(rect),
            color: *color,
        },
        Item::SelectionHighlight { rect, color } => Item::SelectionHighlight {
            rect: mv(rect),
            color: *color,
        },
        Item::Caret { rect, color } => Item::Caret {
            rect: mv(rect),
            color: *color,
        },
        Item::Border {
            rect,
            widths,
            colors,
        } => Item::Border {
            rect: mv(rect),
            widths: *widths,
            colors: *colors,
        },
        Item::Image { image, dest } => Item::Image {
            image: *image,
            dest: mv(dest),
        },
        Item::FillRounded { rect, radii, color } => Item::FillRounded {
            rect: mv(rect),
            radii: *radii,
            color: *color,
        },
        Item::Gradient {
            rect,
            radii,
            gradient,
        } => Item::Gradient {
            rect: mv(rect),
            radii: *radii,
            gradient: gradient.clone(),
        },
        Item::RoundedBorder {
            rect,
            radii,
            widths,
            colors,
        } => Item::RoundedBorder {
            rect: mv(rect),
            radii: *radii,
            widths: *widths,
            colors: *colors,
        },
        Item::Shadow {
            shape,
            radii,
            blur,
            color,
            border_box,
            box_radii,
            inset,
        } => Item::Shadow {
            shape: mv(shape),
            radii: *radii,
            blur: *blur,
            color: *color,
            border_box: mv(border_box),
            box_radii: *box_radii,
            inset: *inset,
        },
        other => other.clone(),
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
