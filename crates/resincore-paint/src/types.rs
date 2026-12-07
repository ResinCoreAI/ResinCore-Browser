//! Plain value types shared by paint and raster.
//!
//! All lengths are fixed point at 1/64 px (`i32`), so results are the same on every OS
//! (phase-2 design §3 rule 4). These types are owned by `resincore-paint` until `resincore-layout`,
//! `resincore-css` and `resincore-text` publish theirs; the integration adapter maps between them.

/// Number of fixed-point units per CSS pixel.
pub const UNITS_PER_PX: i32 = 64;

/// A point in 1/64 px.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Point {
    /// Horizontal position, 1/64 px, growing to the right.
    pub x: i32,
    /// Vertical position, 1/64 px, growing downwards.
    pub y: i32,
}

impl Point {
    /// A point at `(x, y)` in 1/64 px.
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

/// An axis-aligned rectangle in 1/64 px. A rectangle with `width <= 0` or `height <= 0` is
/// empty and paints nothing.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Rect {
    /// Left edge, 1/64 px.
    pub x: i32,
    /// Top edge, 1/64 px.
    pub y: i32,
    /// Width, 1/64 px.
    pub width: i32,
    /// Height, 1/64 px.
    pub height: i32,
}

impl Rect {
    /// A rectangle in 1/64 px.
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// A rectangle given in whole pixels (convenience for tests and chrome drawing).
    pub const fn from_px(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x: x.saturating_mul(UNITS_PER_PX),
            y: y.saturating_mul(UNITS_PER_PX),
            width: width.saturating_mul(UNITS_PER_PX),
            height: height.saturating_mul(UNITS_PER_PX),
        }
    }

    /// True when the rectangle covers no area.
    pub const fn is_empty(&self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    /// Right edge (exclusive) in 1/64 px, computed without overflow.
    pub const fn right(&self) -> i64 {
        self.x as i64 + self.width as i64
    }

    /// Bottom edge (exclusive) in 1/64 px, computed without overflow.
    pub const fn bottom(&self) -> i64 {
        self.y as i64 + self.height as i64
    }

    /// The smallest rectangle containing both (an empty side is ignored). Saturates at the
    /// `i32` range.
    pub fn union(&self, other: &Rect) -> Rect {
        if self.is_empty() {
            return *other;
        }
        if other.is_empty() {
            return *self;
        }
        let x0 = (self.x as i64).min(other.x as i64);
        let y0 = (self.y as i64).min(other.y as i64);
        let x1 = self.right().max(other.right());
        let y1 = self.bottom().max(other.bottom());
        Rect::from_edges(x0, y0, x1, y1)
    }

    /// Builds a rectangle from 64-bit edges, clamping to the `i32` range.
    pub fn from_edges(x0: i64, y0: i64, x1: i64, y1: i64) -> Rect {
        let clamp = |v: i64| v.clamp(i32::MIN as i64, i32::MAX as i64);
        let x = clamp(x0);
        let y = clamp(y0);
        Rect {
            x: x as i32,
            y: y as i32,
            width: clamp((x1 - x).max(0)) as i32,
            height: clamp((y1 - y).max(0)) as i32,
        }
    }
}

/// A colour with straight (not premultiplied) alpha, 8 bits per channel, as CSS computes it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Rgba {
    /// Red.
    pub r: u8,
    /// Green.
    pub g: u8,
    /// Blue.
    pub b: u8,
    /// Alpha; 255 is opaque.
    pub a: u8,
}

impl Rgba {
    /// Fully transparent black.
    pub const TRANSPARENT: Rgba = Rgba::new(0, 0, 0, 0);
    /// Opaque black.
    pub const BLACK: Rgba = Rgba::new(0, 0, 0, 255);
    /// Opaque white.
    pub const WHITE: Rgba = Rgba::new(255, 255, 255, 255);

    /// A colour from straight-alpha channels.
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// An opaque colour.
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }
}

/// Identifies a font face. The mapping from id to font is owned by whoever implements the
/// glyph source (`resincore-gfx::GlyphSource`); paint only carries the id.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, PartialOrd, Ord)]
pub struct FontId(pub u32);

/// Identifies a computed style (the interned `StyleId` of `resincore-css`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, PartialOrd, Ord)]
pub struct StyleId(pub u32);
