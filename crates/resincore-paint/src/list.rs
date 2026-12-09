//! The flat display list (phase-2 design §8.1): items, validation and a byte format.

use core::fmt;
use core::ops::Range;

use crate::types::{FontId, Rect, Rgba};

/// Largest glyph size, in px, that [`DisplayList::validate`] accepts. The rasterizer clamps to
/// the same value.
pub const MAX_GLYPH_SIZE_PX: f32 = 16384.0;

/// Ceilings for a display list (phase-2 design §13).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PaintLimits {
    /// Most items in one list. Default 10,000,000.
    pub max_items: usize,
    /// Most glyph instances in one list. Default 10,000,000.
    pub max_glyphs: usize,
    /// Deepest clip nesting. Default 4,096.
    pub max_clip_depth: usize,
}

impl Default for PaintLimits {
    fn default() -> Self {
        Self {
            max_items: 10_000_000,
            max_glyphs: 10_000_000,
            max_clip_depth: 4096,
        }
    }
}

/// One drawing command. Coordinates are 1/64 px in display-list space, which is the document
/// shifted up by the scroll offset: `(0, 0)` is the top-left of the visible area.
#[derive(Clone, PartialEq, Debug)]
pub enum Item {
    /// Fill a rectangle with a colour (source-over).
    FillRect {
        /// Area to fill.
        rect: Rect,
        /// Fill colour (straight alpha).
        color: Rgba,
    },
    /// Solid border inside `rect` (the border box). Order of `widths` and `colors`:
    /// top, right, bottom, left.
    Border {
        /// Border box.
        rect: Rect,
        /// Side widths in 1/64 px: top, right, bottom, left.
        widths: [i32; 4],
        /// Side colours: top, right, bottom, left.
        colors: [Rgba; 4],
    },
    /// Draw `glyphs[range]` from one font at one size in one colour.
    Glyphs {
        /// Font of every glyph in the range.
        font: FontId,
        /// Font size in px (the em square maps to this many pixels).
        size_px: f32,
        /// Glyph colour (straight alpha).
        color: Rgba,
        /// Index range into [`DisplayList::glyphs`].
        range: Range<u32>,
    },
    /// Intersect the clip with `rect` until the matching [`Item::PopClip`].
    PushClip {
        /// Clip rectangle.
        rect: Rect,
    },
    /// Restore the clip that was current before the matching [`Item::PushClip`].
    PopClip,
    /// Draw image `image` scaled into `dest` (phase-3 design §7). The bitmap comes from the
    /// rasterizer's image source; an unknown key draws nothing.
    Image {
        /// Key of the decoded bitmap, issued by the page.
        image: u32,
        /// Destination rectangle.
        dest: Rect,
    },
    /// Open a scroll container (phase-3 design §6.1): clip to `clip`, then shift everything
    /// until the matching [`Item::PopScroll`] by `-offset` (1/64 px). Counts as a clip level.
    PushScroll {
        /// Container's padding box in the parent's space.
        clip: Rect,
        /// Scroll offset x, y (1/64 px, never negative).
        offset: [i32; 2],
    },
    /// Close the scroll container opened by the matching [`Item::PushScroll`].
    PopScroll,
    /// Open a stacking context drawn as a group with `opacity` (255 = opaque).
    PushStackingContext {
        /// Group opacity, 0–255.
        opacity: u8,
    },
    /// Close the matching [`Item::PushStackingContext`] or [`Item::PushTransform`].
    PopStackingContext,
    /// Open a stacking context drawn flat into a layer and then mapped onto the target
    /// through a projective warp (a 3D transform, CSS Transforms 2). Closed by
    /// [`Item::PopStackingContext`].
    PushTransform {
        /// The warp and the group opacity.
        warp: Box<Warp>,
    },
    /// Selection highlight behind selected text (phase-3 design §8).
    SelectionHighlight {
        /// Highlighted area.
        rect: Rect,
        /// Highlight colour (straight alpha).
        color: Rgba,
    },
    /// Text caret of a focused editable control (phase-3 design §9).
    Caret {
        /// Caret rectangle.
        rect: Rect,
        /// Caret colour (straight alpha).
        color: Rgba,
    },
    /// Fill a rectangle with rounded corners (modern-css design §5).
    FillRounded {
        /// Area to fill.
        rect: Rect,
        /// Corner radii, 1/64 px: top-left x, y, top-right x, y, bottom-right x, y,
        /// bottom-left x, y.
        radii: [i32; 8],
        /// Fill colour (straight alpha).
        color: Rgba,
    },
    /// Fill a rectangle (rounded by `radii`) with a gradient.
    Gradient {
        /// Area to fill.
        rect: Rect,
        /// Corner radii as in [`Item::FillRounded`].
        radii: [i32; 8],
        /// The gradient, its geometry relative to `rect`'s origin.
        gradient: Box<GradientPaint>,
    },
    /// A solid border with rounded corners, in one colour (the first visible side's).
    RoundedBorder {
        /// Border box.
        rect: Rect,
        /// Outer corner radii as in [`Item::FillRounded`].
        radii: [i32; 8],
        /// Side widths in 1/64 px: top, right, bottom, left.
        widths: [i32; 4],
        /// Side colours: top, right, bottom, left.
        colors: [Rgba; 4],
    },
    /// A box shadow (CSS Backgrounds 3 §7.1).
    Shadow {
        /// The shadow's shape before blurring.
        shape: Rect,
        /// Corner radii of `shape`.
        radii: [i32; 8],
        /// Blur radius, 1/64 px.
        blur: i32,
        /// Shadow colour (straight alpha).
        color: Rgba,
        /// The box the shadow belongs to: an outer shadow is drawn only outside it, an inset
        /// one only inside it.
        border_box: Rect,
        /// Corner radii of `border_box`.
        box_radii: [i32; 8],
        /// `inset` (then `shape` is the inner edge of the shadow).
        inset: bool,
    },
}

/// A projective warp of a group ([`Item::PushTransform`]).
#[derive(Clone, PartialEq, Debug)]
pub struct Warp {
    /// Homography, row-major on `(x, y, 1)` in CSS px of display-list space: a point of the
    /// content as drawn flat goes to `(m0 x + m1 y + m2, m3 x + m4 y + m5) / (m6 x + m7 y +
    /// m8)`. Where that divisor is not positive the content is behind the viewer and not
    /// drawn.
    pub matrix: [f64; 9],
    /// The area the flat content may cover (display-list coordinates, 1/64 px); the
    /// rasterizer's layer covers no more than it.
    pub bounds: Rect,
    /// Group opacity, 0–255.
    pub opacity: u8,
}

/// Most color stops a [`GradientPaint`] may have.
pub const MAX_GRADIENT_STOPS: usize = 256;

/// A gradient ready to draw (modern-css design §5).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct GradientPaint {
    /// Radial (else linear).
    pub radial: bool,
    /// Linear: start x, y and end x, y of the gradient line; radial: center x, y and radii
    /// x, y of the 100% ellipse. 1/64 px relative to the item's rectangle.
    pub geom: [i32; 4],
    /// Repeats between its first and last stop.
    pub repeating: bool,
    /// Color stops: position in 1/65536 of the gradient line (or ray), ascending, and color
    /// (straight alpha).
    pub stops: Vec<(i32, Rgba)>,
    /// Tiling (a `background-size` smaller than the area, CSS Backgrounds 3 §3.9): x, y of
    /// one tile relative to the item's rectangle (`geom` is that tile's gradient) and the
    /// tile width and height, 1/64 px. A width (height) of 0 does not repeat along x (y).
    pub tile: [i32; 4],
}

/// One positioned glyph. `x`/`y` is the glyph origin on the baseline, 1/64 px.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct GlyphInstance {
    /// Glyph id in the font of the owning [`Item::Glyphs`].
    pub glyph: u16,
    /// Pen x position, 1/64 px.
    pub x: i32,
    /// Baseline y position, 1/64 px.
    pub y: i32,
}

/// A flat, pointer-free list of drawing commands.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct DisplayList {
    /// Commands in painting order.
    pub items: Vec<Item>,
    /// Glyph instances referenced by [`Item::Glyphs`] ranges.
    pub glyphs: Vec<GlyphInstance>,
    /// Approximate union of everything painted (glyph ink is estimated from the font size).
    pub bounds: Rect,
}

/// Why [`DisplayList::validate`] rejected a list. `item` is the index into `items`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ValidateError {
    /// More items than [`PaintLimits::max_items`].
    TooManyItems,
    /// More glyph instances than [`PaintLimits::max_glyphs`].
    TooManyGlyphs,
    /// A [`Item::PopClip`] with no open [`Item::PushClip`].
    UnbalancedPopClip {
        /// Offending item.
        item: usize,
    },
    /// The list ended with this many clips still open.
    UnclosedClip {
        /// Clips left open.
        open: usize,
    },
    /// Clip nesting deeper than [`PaintLimits::max_clip_depth`].
    ClipTooDeep {
        /// Offending item.
        item: usize,
    },
    /// A glyph range that is reversed or reaches past the end of `glyphs`.
    GlyphRangeOutOfBounds {
        /// Offending item.
        item: usize,
    },
    /// A glyph size that is not finite, not positive, or above [`MAX_GLYPH_SIZE_PX`].
    BadGlyphSize {
        /// Offending item.
        item: usize,
    },
    /// A rectangle with negative width or height, or a negative border width.
    NegativeSize {
        /// Offending item.
        item: usize,
    },
    /// A [`Item::PopScroll`] or [`Item::PopStackingContext`] that does not close the innermost
    /// open group of the same kind.
    UnbalancedGroup {
        /// Offending item.
        item: usize,
    },
    /// A negative scroll offset.
    NegativeScroll {
        /// Offending item.
        item: usize,
    },
    /// A warp matrix that is not finite.
    BadWarp {
        /// Offending item.
        item: usize,
    },
}

impl fmt::Display for ValidateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManyItems => f.write_str("too many display items"),
            Self::TooManyGlyphs => f.write_str("too many glyph instances"),
            Self::UnbalancedPopClip { item } => write!(f, "item {item}: PopClip without PushClip"),
            Self::UnclosedClip { open } => write!(f, "{open} clip(s) never popped"),
            Self::ClipTooDeep { item } => write!(f, "item {item}: clip nesting too deep"),
            Self::UnbalancedGroup { item } => write!(f, "item {item}: closes the wrong group"),
            Self::NegativeScroll { item } => write!(f, "item {item}: negative scroll offset"),
            Self::BadWarp { item } => write!(f, "item {item}: warp matrix not finite"),
            Self::GlyphRangeOutOfBounds { item } => {
                write!(f, "item {item}: glyph range out of bounds")
            }
            Self::BadGlyphSize { item } => write!(f, "item {item}: invalid glyph size"),
            Self::NegativeSize { item } => write!(f, "item {item}: negative size"),
        }
    }
}

impl std::error::Error for ValidateError {}

/// Why [`DisplayList::decode`] rejected a byte string.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DecodeError {
    /// Missing or wrong magic/version.
    BadMagic,
    /// The input ended in the middle of a field.
    Truncated,
    /// An item tag that is not defined.
    BadTag(u8),
    /// A count above the limits.
    TooLarge,
    /// Bytes left after the list.
    TrailingBytes,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadMagic => f.write_str("not a display list"),
            Self::Truncated => f.write_str("truncated display list"),
            Self::BadTag(t) => write!(f, "unknown item tag {t}"),
            Self::TooLarge => f.write_str("display list over limits"),
            Self::TrailingBytes => f.write_str("trailing bytes after display list"),
        }
    }
}

impl std::error::Error for DecodeError {}

const MAGIC: &[u8; 4] = b"PDL1";
const TAG_FILL: u8 = 1;
const TAG_BORDER: u8 = 2;
const TAG_GLYPHS: u8 = 3;
const TAG_PUSH: u8 = 4;
const TAG_POP: u8 = 5;
const TAG_IMAGE: u8 = 6;
const TAG_PUSH_SCROLL: u8 = 7;
const TAG_POP_SCROLL: u8 = 8;
const TAG_PUSH_STACK: u8 = 9;
const TAG_POP_STACK: u8 = 10;
const TAG_SELECTION: u8 = 11;
const TAG_CARET: u8 = 12;
const TAG_FILL_ROUNDED: u8 = 13;
const TAG_GRADIENT: u8 = 14;
const TAG_ROUNDED_BORDER: u8 = 15;
const TAG_SHADOW: u8 = 16;
const TAG_PUSH_TRANSFORM: u8 = 17;

impl DisplayList {
    /// An empty list.
    pub fn new() -> Self {
        Self::default()
    }

    /// Checks the list against the default [`PaintLimits`].
    pub fn validate(&self) -> Result<(), ValidateError> {
        self.validate_with(&PaintLimits::default())
    }

    /// Checks item and glyph counts, clip balance and depth, glyph ranges, glyph sizes and
    /// negative sizes. Rasterizing never panics on an invalid list, but an invalid list may
    /// draw differently from what its author meant.
    pub fn validate_with(&self, limits: &PaintLimits) -> Result<(), ValidateError> {
        if self.items.len() > limits.max_items {
            return Err(ValidateError::TooManyItems);
        }
        if self.glyphs.len() > limits.max_glyphs {
            return Err(ValidateError::TooManyGlyphs);
        }
        // Open groups, innermost last: clips and scroll containers share the clip depth limit.
        let mut open: Vec<u8> = Vec::new();
        let clip_levels = |open: &[u8]| open.iter().filter(|k| **k != TAG_PUSH_STACK).count();
        let neg = |r: &Rect| r.width < 0 || r.height < 0;
        for (i, item) in self.items.iter().enumerate() {
            match item {
                Item::FillRect { rect, .. } => {
                    if neg(rect) {
                        return Err(ValidateError::NegativeSize { item: i });
                    }
                }
                Item::Border { rect, widths, .. } => {
                    if neg(rect) || widths.iter().any(|w| *w < 0) {
                        return Err(ValidateError::NegativeSize { item: i });
                    }
                }
                Item::Glyphs { size_px, range, .. } => {
                    if !(size_px.is_finite() && *size_px > 0.0 && *size_px <= MAX_GLYPH_SIZE_PX) {
                        return Err(ValidateError::BadGlyphSize { item: i });
                    }
                    if range.start > range.end || range.end as usize > self.glyphs.len() {
                        return Err(ValidateError::GlyphRangeOutOfBounds { item: i });
                    }
                }
                Item::PushClip { rect } => {
                    if neg(rect) {
                        return Err(ValidateError::NegativeSize { item: i });
                    }
                    open.push(TAG_PUSH);
                    if clip_levels(&open) > limits.max_clip_depth {
                        return Err(ValidateError::ClipTooDeep { item: i });
                    }
                }
                Item::PopClip => {
                    if open.last() != Some(&TAG_PUSH) {
                        return Err(ValidateError::UnbalancedPopClip { item: i });
                    }
                    open.pop();
                }
                Item::PushScroll { clip, offset } => {
                    if neg(clip) {
                        return Err(ValidateError::NegativeSize { item: i });
                    }
                    if offset.iter().any(|o| *o < 0) {
                        return Err(ValidateError::NegativeScroll { item: i });
                    }
                    open.push(TAG_PUSH_SCROLL);
                    if clip_levels(&open) > limits.max_clip_depth {
                        return Err(ValidateError::ClipTooDeep { item: i });
                    }
                }
                Item::PopScroll => {
                    if open.last() != Some(&TAG_PUSH_SCROLL) {
                        return Err(ValidateError::UnbalancedGroup { item: i });
                    }
                    open.pop();
                }
                Item::PushStackingContext { .. } | Item::PushTransform { .. } => {
                    if let Item::PushTransform { warp } = item {
                        if neg(&warp.bounds) {
                            return Err(ValidateError::NegativeSize { item: i });
                        }
                        if !warp.matrix.iter().all(|v| v.is_finite()) {
                            return Err(ValidateError::BadWarp { item: i });
                        }
                    }
                    open.push(TAG_PUSH_STACK);
                    if open.len() - clip_levels(&open) > limits.max_clip_depth {
                        return Err(ValidateError::ClipTooDeep { item: i });
                    }
                }
                Item::PopStackingContext => {
                    if open.last() != Some(&TAG_PUSH_STACK) {
                        return Err(ValidateError::UnbalancedGroup { item: i });
                    }
                    open.pop();
                }
                Item::Gradient { rect, gradient, .. } => {
                    if neg(rect)
                        || gradient.tile[2] < 0
                        || gradient.tile[3] < 0
                        || gradient.stops.len() > MAX_GRADIENT_STOPS
                        || gradient.stops.windows(2).any(|w| w[1].0 < w[0].0)
                    {
                        return Err(ValidateError::NegativeSize { item: i });
                    }
                }
                Item::RoundedBorder { rect, widths, .. } => {
                    if neg(rect) || widths.iter().any(|w| *w < 0) {
                        return Err(ValidateError::NegativeSize { item: i });
                    }
                }
                Item::Shadow {
                    shape,
                    border_box,
                    blur,
                    ..
                } => {
                    if neg(shape) || neg(border_box) || *blur < 0 {
                        return Err(ValidateError::NegativeSize { item: i });
                    }
                }
                Item::Image { dest: rect, .. }
                | Item::FillRounded { rect, .. }
                | Item::SelectionHighlight { rect, .. }
                | Item::Caret { rect, .. } => {
                    if neg(rect) {
                        return Err(ValidateError::NegativeSize { item: i });
                    }
                }
            }
        }
        if !open.is_empty() {
            return Err(ValidateError::UnclosedClip { open: open.len() });
        }
        Ok(())
    }

    /// Appends the list in a compact little-endian byte format (for fuzzing, IPC and tests).
    /// [`DisplayList::decode`] reads it back exactly.
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(MAGIC);
        put_rect(out, &self.bounds);
        put_u32(out, self.items.len() as u32);
        for item in &self.items {
            match item {
                Item::FillRect { rect, color } => {
                    out.push(TAG_FILL);
                    put_rect(out, rect);
                    put_rgba(out, *color);
                }
                Item::Border {
                    rect,
                    widths,
                    colors,
                } => {
                    out.push(TAG_BORDER);
                    put_rect(out, rect);
                    for w in widths {
                        put_i32(out, *w);
                    }
                    for c in colors {
                        put_rgba(out, *c);
                    }
                }
                Item::Glyphs {
                    font,
                    size_px,
                    color,
                    range,
                } => {
                    out.push(TAG_GLYPHS);
                    put_u32(out, font.0);
                    put_u32(out, size_px.to_bits());
                    put_rgba(out, *color);
                    put_u32(out, range.start);
                    put_u32(out, range.end);
                }
                Item::PushClip { rect } => {
                    out.push(TAG_PUSH);
                    put_rect(out, rect);
                }
                Item::PopClip => out.push(TAG_POP),
                Item::Image { image, dest } => {
                    out.push(TAG_IMAGE);
                    put_u32(out, *image);
                    put_rect(out, dest);
                }
                Item::PushScroll { clip, offset } => {
                    out.push(TAG_PUSH_SCROLL);
                    put_rect(out, clip);
                    put_i32(out, offset[0]);
                    put_i32(out, offset[1]);
                }
                Item::PopScroll => out.push(TAG_POP_SCROLL),
                Item::PushStackingContext { opacity } => {
                    out.push(TAG_PUSH_STACK);
                    out.push(*opacity);
                }
                Item::PopStackingContext => out.push(TAG_POP_STACK),
                Item::PushTransform { warp } => {
                    out.push(TAG_PUSH_TRANSFORM);
                    for v in warp.matrix {
                        out.extend_from_slice(&v.to_bits().to_le_bytes());
                    }
                    put_rect(out, &warp.bounds);
                    out.push(warp.opacity);
                }
                Item::SelectionHighlight { rect, color } => {
                    out.push(TAG_SELECTION);
                    put_rect(out, rect);
                    put_rgba(out, *color);
                }
                Item::Caret { rect, color } => {
                    out.push(TAG_CARET);
                    put_rect(out, rect);
                    put_rgba(out, *color);
                }
                Item::FillRounded { rect, radii, color } => {
                    out.push(TAG_FILL_ROUNDED);
                    put_rect(out, rect);
                    radii.iter().for_each(|v| put_i32(out, *v));
                    put_rgba(out, *color);
                }
                Item::Gradient {
                    rect,
                    radii,
                    gradient,
                } => {
                    out.push(TAG_GRADIENT);
                    put_rect(out, rect);
                    radii.iter().for_each(|v| put_i32(out, *v));
                    let tiled = gradient.tile[2] > 0 || gradient.tile[3] > 0;
                    out.push(
                        u8::from(gradient.radial)
                            | (u8::from(gradient.repeating) << 1)
                            | (u8::from(tiled) << 2),
                    );
                    gradient.geom.iter().for_each(|v| put_i32(out, *v));
                    if tiled {
                        gradient.tile.iter().for_each(|v| put_i32(out, *v));
                    }
                    let n = gradient.stops.len().min(MAX_GRADIENT_STOPS);
                    put_u32(out, n as u32);
                    for (p, c) in gradient.stops.iter().take(n) {
                        put_i32(out, *p);
                        put_rgba(out, *c);
                    }
                }
                Item::RoundedBorder {
                    rect,
                    radii,
                    widths,
                    colors,
                } => {
                    out.push(TAG_ROUNDED_BORDER);
                    put_rect(out, rect);
                    radii.iter().for_each(|v| put_i32(out, *v));
                    widths.iter().for_each(|v| put_i32(out, *v));
                    colors.iter().for_each(|c| put_rgba(out, *c));
                }
                Item::Shadow {
                    shape,
                    radii,
                    blur,
                    color,
                    border_box,
                    box_radii,
                    inset,
                } => {
                    out.push(TAG_SHADOW);
                    put_rect(out, shape);
                    radii.iter().for_each(|v| put_i32(out, *v));
                    put_i32(out, *blur);
                    put_rgba(out, *color);
                    put_rect(out, border_box);
                    box_radii.iter().for_each(|v| put_i32(out, *v));
                    out.push(u8::from(*inset));
                }
            }
        }
        put_u32(out, self.glyphs.len() as u32);
        for g in &self.glyphs {
            out.extend_from_slice(&g.glyph.to_le_bytes());
            put_i32(out, g.x);
            put_i32(out, g.y);
        }
    }

    /// Reads a list written by [`DisplayList::encode`]. The result is not validated; call
    /// [`DisplayList::validate_with`] if the bytes are untrusted. Never allocates more than the
    /// input length allows.
    pub fn decode(bytes: &[u8], limits: &PaintLimits) -> Result<DisplayList, DecodeError> {
        let mut r = Reader { bytes, pos: 0 };
        if r.take(4).ok_or(DecodeError::BadMagic)? != MAGIC {
            return Err(DecodeError::BadMagic);
        }
        let bounds = r.rect()?;
        let n_items = r.u32()? as usize;
        if n_items > limits.max_items {
            return Err(DecodeError::TooLarge);
        }
        // Every item takes at least one byte, so the capacity is bounded by the input.
        let mut items = Vec::with_capacity(n_items.min(r.remaining()));
        for _ in 0..n_items {
            let tag = r.u8()?;
            let item = match tag {
                TAG_FILL => Item::FillRect {
                    rect: r.rect()?,
                    color: r.rgba()?,
                },
                TAG_BORDER => {
                    let rect = r.rect()?;
                    let mut widths = [0i32; 4];
                    for w in &mut widths {
                        *w = r.i32()?;
                    }
                    let mut colors = [Rgba::TRANSPARENT; 4];
                    for c in &mut colors {
                        *c = r.rgba()?;
                    }
                    Item::Border {
                        rect,
                        widths,
                        colors,
                    }
                }
                TAG_GLYPHS => Item::Glyphs {
                    font: FontId(r.u32()?),
                    size_px: f32::from_bits(r.u32()?),
                    color: r.rgba()?,
                    range: r.u32()?..r.u32()?,
                },
                TAG_PUSH => Item::PushClip { rect: r.rect()? },
                TAG_POP => Item::PopClip,
                TAG_IMAGE => Item::Image {
                    image: r.u32()?,
                    dest: r.rect()?,
                },
                TAG_PUSH_SCROLL => Item::PushScroll {
                    clip: r.rect()?,
                    offset: [r.i32()?, r.i32()?],
                },
                TAG_POP_SCROLL => Item::PopScroll,
                TAG_PUSH_STACK => Item::PushStackingContext { opacity: r.u8()? },
                TAG_POP_STACK => Item::PopStackingContext,
                TAG_PUSH_TRANSFORM => {
                    let mut matrix = [0.0; 9];
                    for v in &mut matrix {
                        let lo = u64::from(r.u32()?);
                        let hi = u64::from(r.u32()?);
                        *v = f64::from_bits(lo | (hi << 32));
                    }
                    Item::PushTransform {
                        warp: Box::new(Warp {
                            matrix,
                            bounds: r.rect()?,
                            opacity: r.u8()?,
                        }),
                    }
                }
                TAG_SELECTION => Item::SelectionHighlight {
                    rect: r.rect()?,
                    color: r.rgba()?,
                },
                TAG_CARET => Item::Caret {
                    rect: r.rect()?,
                    color: r.rgba()?,
                },
                TAG_FILL_ROUNDED => Item::FillRounded {
                    rect: r.rect()?,
                    radii: r.radii()?,
                    color: r.rgba()?,
                },
                TAG_GRADIENT => {
                    let rect = r.rect()?;
                    let radii = r.radii()?;
                    let flags = r.u8()?;
                    let geom = [r.i32()?, r.i32()?, r.i32()?, r.i32()?];
                    let tile = if flags & 4 != 0 {
                        [r.i32()?, r.i32()?, r.i32()?, r.i32()?]
                    } else {
                        [0; 4]
                    };
                    let n = r.u32()? as usize;
                    if n > MAX_GRADIENT_STOPS {
                        return Err(DecodeError::TooLarge);
                    }
                    let mut stops = Vec::with_capacity(n.min(r.remaining() / 8));
                    for _ in 0..n {
                        stops.push((r.i32()?, r.rgba()?));
                    }
                    Item::Gradient {
                        rect,
                        radii,
                        gradient: Box::new(GradientPaint {
                            radial: flags & 1 != 0,
                            geom,
                            repeating: flags & 2 != 0,
                            stops,
                            tile,
                        }),
                    }
                }
                TAG_ROUNDED_BORDER => {
                    let rect = r.rect()?;
                    let radii = r.radii()?;
                    let widths = [r.i32()?, r.i32()?, r.i32()?, r.i32()?];
                    let colors = [r.rgba()?, r.rgba()?, r.rgba()?, r.rgba()?];
                    Item::RoundedBorder {
                        rect,
                        radii,
                        widths,
                        colors,
                    }
                }
                TAG_SHADOW => Item::Shadow {
                    shape: r.rect()?,
                    radii: r.radii()?,
                    blur: r.i32()?,
                    color: r.rgba()?,
                    border_box: r.rect()?,
                    box_radii: r.radii()?,
                    inset: r.u8()? != 0,
                },
                other => return Err(DecodeError::BadTag(other)),
            };
            items.push(item);
        }
        let n_glyphs = r.u32()? as usize;
        if n_glyphs > limits.max_glyphs {
            return Err(DecodeError::TooLarge);
        }
        let mut glyphs = Vec::with_capacity(n_glyphs.min(r.remaining() / 10));
        for _ in 0..n_glyphs {
            let glyph = u16::from_le_bytes([r.u8()?, r.u8()?]);
            let x = r.i32()?;
            let y = r.i32()?;
            glyphs.push(GlyphInstance { glyph, x, y });
        }
        if r.remaining() != 0 {
            return Err(DecodeError::TrailingBytes);
        }
        Ok(DisplayList {
            items,
            glyphs,
            bounds,
        })
    }
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_i32(out: &mut Vec<u8>, v: i32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_rect(out: &mut Vec<u8>, r: &Rect) {
    put_i32(out, r.x);
    put_i32(out, r.y);
    put_i32(out, r.width);
    put_i32(out, r.height);
}

fn put_rgba(out: &mut Vec<u8>, c: Rgba) {
    out.extend_from_slice(&[c.r, c.g, c.b, c.a]);
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        let s = self.bytes.get(self.pos..end)?;
        self.pos = end;
        Some(s)
    }

    fn u8(&mut self) -> Result<u8, DecodeError> {
        self.take(1)
            .and_then(|s| s.first().copied())
            .ok_or(DecodeError::Truncated)
    }

    fn u32(&mut self) -> Result<u32, DecodeError> {
        let s = self.take(4).ok_or(DecodeError::Truncated)?;
        let mut b = [0u8; 4];
        b.copy_from_slice(s);
        Ok(u32::from_le_bytes(b))
    }

    fn i32(&mut self) -> Result<i32, DecodeError> {
        self.u32().map(|v| v as i32)
    }

    fn rect(&mut self) -> Result<Rect, DecodeError> {
        Ok(Rect {
            x: self.i32()?,
            y: self.i32()?,
            width: self.i32()?,
            height: self.i32()?,
        })
    }

    fn radii(&mut self) -> Result<[i32; 8], DecodeError> {
        let mut v = [0i32; 8];
        for x in &mut v {
            *x = self.i32()?;
        }
        Ok(v)
    }

    fn rgba(&mut self) -> Result<Rgba, DecodeError> {
        let s = self.take(4).ok_or(DecodeError::Truncated)?;
        match s {
            [r, g, b, a] => Ok(Rgba::new(*r, *g, *b, *a)),
            _ => Err(DecodeError::Truncated),
        }
    }
}
