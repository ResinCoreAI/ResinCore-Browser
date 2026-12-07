//! Filled paths outside the display list (shell chrome, tests).

use resincore_paint::{Rect, Rgba};

use crate::canvas::{Canvas, premultiply, usable};
use crate::coverage::{IRect, Lines, Scratch};
use crate::raster::{fill_lines, round_rect};

/// A path of straight and quadratic segments in 1/64 px, filled with the nonzero rule.
/// Holds at most 262,144 segments after flattening; more are dropped.
#[derive(Clone, Debug, Default)]
pub struct Path {
    lines: Lines,
}

impl Path {
    /// An empty path.
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts a new contour at `(x, y)` (closing the previous one).
    pub fn move_to(&mut self, x: i32, y: i32) {
        self.lines.move_to(x as i64 * 4, y as i64 * 4);
    }

    /// Straight segment to `(x, y)`.
    pub fn line_to(&mut self, x: i32, y: i32) {
        self.lines.line_to(x as i64 * 4, y as i64 * 4);
    }

    /// Quadratic Bézier with control point `(cx, cy)` to `(x, y)`.
    pub fn quad_to(&mut self, cx: i32, cy: i32, x: i32, y: i32) {
        self.lines
            .quad_to(cx as i64 * 4, cy as i64 * 4, x as i64 * 4, y as i64 * 4);
    }

    /// Closes the current contour.
    pub fn close(&mut self) {
        self.lines.close();
    }
}

/// Fills `path` in `color` (source-over, anti-aliased, nonzero rule) inside `clip`
/// (1/64 px, rounded to whole pixels), in canvas coordinates.
pub fn fill_path(target: &mut Canvas, path: &Path, color: Rgba, clip: Rect) {
    if color.a == 0 {
        return;
    }
    let mut lines = path.lines.clone();
    lines.close();
    let (w, rows) = usable(target);
    let c = round_rect(&clip).intersect(&IRect {
        x0: 0,
        y0: 0,
        x1: w as i32,
        y1: rows as i32,
    });
    if c.is_empty() {
        return;
    }
    fill_lines(
        target,
        &lines.lines,
        premultiply(color),
        c,
        &mut Scratch::default(),
    );
}
