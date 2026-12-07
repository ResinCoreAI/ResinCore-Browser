//! Fixed-point geometry: every length is an `i32` in 1/64 px, clamped to ±2^24 px.
//!
//! All arithmetic that can grow goes through [`add`], [`sub`], [`mul_div`] or [`clamp`], so
//! no input can overflow an `i32` (a debug-build overflow would be a panic).

/// One CSS pixel in layout units (1/64 px).
pub const PX: i32 = 64;

/// Largest coordinate magnitude: 2^24 px (phase-2 design §13), in 1/64 px.
pub const MAX_COORD: i32 = (1 << 24) * PX;

/// Clamp a wide value into the coordinate range.
#[inline]
pub fn clamp(v: i64) -> i32 {
    // The clamp bounds fit in i32, so the cast cannot truncate.
    v.clamp(-i64::from(MAX_COORD), i64::from(MAX_COORD)) as i32
}

/// `a + b`, clamped.
#[inline]
pub fn add(a: i32, b: i32) -> i32 {
    clamp(i64::from(a) + i64::from(b))
}

/// `a - b`, clamped.
#[inline]
pub fn sub(a: i32, b: i32) -> i32 {
    clamp(i64::from(a) - i64::from(b))
}

/// `a * num / den` with a wide intermediate, clamped; `den == 0` gives 0.
#[inline]
pub fn mul_div(a: i32, num: i32, den: i32) -> i32 {
    if den == 0 {
        return 0;
    }
    clamp(i64::from(a) * i64::from(num) / i64::from(den))
}

/// A point in 1/64 px.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Point {
    /// Horizontal position.
    pub x: i32,
    /// Vertical position.
    pub y: i32,
}

/// An axis-aligned rectangle in 1/64 px.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rect {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width (never negative in layout output).
    pub width: i32,
    /// Height (never negative in layout output).
    pub height: i32,
}

impl Rect {
    /// Build a rectangle.
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Right edge.
    pub fn right(&self) -> i32 {
        add(self.x, self.width)
    }

    /// Bottom edge.
    pub fn bottom(&self) -> i32 {
        add(self.y, self.height)
    }
}

/// Four side values (top, right, bottom, left) in 1/64 px.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Edges {
    /// Top side.
    pub top: i32,
    /// Right side.
    pub right: i32,
    /// Bottom side.
    pub bottom: i32,
    /// Left side.
    pub left: i32,
}

impl Edges {
    /// All sides zero.
    pub const ZERO: Edges = Edges {
        top: 0,
        right: 0,
        bottom: 0,
        left: 0,
    };

    /// `left + right`, clamped.
    pub fn horizontal(&self) -> i32 {
        add(self.left, self.right)
    }

    /// `top + bottom`, clamped.
    pub fn vertical(&self) -> i32 {
        add(self.top, self.bottom)
    }
}

/// A set of adjoining margins being collapsed (CSS 2.1 §8.3.1): the largest positive and the
/// most negative margin seen so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Margin {
    pos: i32,
    neg: i32,
}

impl Margin {
    pub(crate) fn of(v: i32) -> Self {
        let mut m = Margin::default();
        m.adjoin(v);
        m
    }

    pub(crate) fn adjoin(&mut self, v: i32) {
        if v > 0 {
            self.pos = self.pos.max(v);
        } else {
            self.neg = self.neg.min(v);
        }
    }

    pub(crate) fn join(mut self, other: Margin) -> Margin {
        self.pos = self.pos.max(other.pos);
        self.neg = self.neg.min(other.neg);
        self
    }

    pub(crate) fn resolve(self) -> i32 {
        add(self.pos, self.neg)
    }
}
