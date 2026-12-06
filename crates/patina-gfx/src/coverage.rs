//! Integer coverage-accumulation path filler.
//!
//! Paths are flattened to line segments in sub-pixel units (1/256 px). Each segment adds, per
//! pixel cell it crosses, a signed `cover` (its vertical extent) and `area` (extent times the
//! sum of its entry and exit x within the cell). A left-to-right prefix sum over a row gives
//! the signed coverage of each pixel; `min(|coverage|, 1)` is the nonzero fill rule for
//! anti-aliased edges (exact away from pixels where several edges meet). Everything is integer
//! arithmetic with one rounding to 8 bits, so results are identical on every CPU.
//!
//! The filler works on bands of [`BAND`] rows inside the clip box, so memory is bounded by the
//! clip width, never by input coordinates.

/// Sub-pixel bits: coordinates are in 1/256 px.
pub(crate) const SUB_BITS: u32 = 8;
const SUB: i64 = 1 << SUB_BITS;
/// Coordinates are clamped to ±2^28 sub-pixel units (±1,048,576 px) so products fit in i64.
pub(crate) const COORD_MAX: i64 = 1 << 28;
/// Most line segments in one path; further segments are dropped.
pub(crate) const MAX_LINES: usize = 1 << 18;
/// Most segments one quadratic curve is flattened into.
const MAX_QUAD_SEGMENTS: i64 = 512;
/// Flattening tolerance in sub-pixel units (1/16 px).
const FLATTEN_TOLERANCE: i64 = 16;
/// Rows per band.
const BAND: usize = 16;
/// Full coverage in accumulator units: 2 * SUB * SUB.
const FULL: i64 = 2 * SUB * SUB;

/// A pixel-aligned box: `x0..x1` × `y0..y1`, whole pixels.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct IRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl IRect {
    pub(crate) fn is_empty(&self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }

    pub(crate) fn intersect(&self, o: &IRect) -> IRect {
        IRect {
            x0: self.x0.max(o.x0),
            y0: self.y0.max(o.y0),
            x1: self.x1.min(o.x1),
            y1: self.y1.min(o.y1),
        }
    }
}

/// A segment in sub-pixel units.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Line {
    pub x0: i64,
    pub y0: i64,
    pub x1: i64,
    pub y1: i64,
}

/// Collects contours as line segments, closing every contour.
#[derive(Clone, Debug, Default)]
pub(crate) struct Lines {
    pub lines: Vec<Line>,
    start: (i64, i64),
    cur: (i64, i64),
    open: bool,
}

fn clamp_coord(v: i64) -> i64 {
    v.clamp(-COORD_MAX, COORD_MAX)
}

/// `round(a / b)` with halves rounded towards positive infinity, for any sign of `b`
/// (`b != 0`). Integer only, so deterministic.
#[inline]
pub(crate) fn div_round(a: i64, b: i64) -> i64 {
    let (a, b) = if b < 0 { (-a, -b) } else { (a, b) };
    (a + b / 2).div_euclid(b)
}

impl Lines {
    /// Empties the path. The pen returns to `(0, 0)`, so a path that starts without
    /// `move_to` does not depend on what was drawn before.
    pub(crate) fn clear(&mut self) {
        self.lines.clear();
        self.start = (0, 0);
        self.cur = (0, 0);
        self.open = false;
    }

    fn push(&mut self, x0: i64, y0: i64, x1: i64, y1: i64) {
        if y0 != y1 && self.lines.len() < MAX_LINES {
            self.lines.push(Line { x0, y0, x1, y1 });
        }
    }

    /// Starts a contour (closing the previous one).
    pub(crate) fn move_to(&mut self, x: i64, y: i64) {
        self.close();
        let p = (clamp_coord(x), clamp_coord(y));
        self.start = p;
        self.cur = p;
        self.open = true;
    }

    pub(crate) fn line_to(&mut self, x: i64, y: i64) {
        if !self.open {
            self.move_to(self.cur.0, self.cur.1);
        }
        let (x, y) = (clamp_coord(x), clamp_coord(y));
        self.push(self.cur.0, self.cur.1, x, y);
        self.cur = (x, y);
    }

    /// Quadratic Bézier from the current point, flattened so the chord error stays under
    /// [`FLATTEN_TOLERANCE`] (up to [`MAX_QUAD_SEGMENTS`] segments).
    pub(crate) fn quad_to(&mut self, cx: i64, cy: i64, x: i64, y: i64) {
        if !self.open {
            self.move_to(self.cur.0, self.cur.1);
        }
        let (x0, y0) = self.cur;
        let (cx, cy) = (clamp_coord(cx), clamp_coord(cy));
        let (x2, y2) = (clamp_coord(x), clamp_coord(y));
        // Uniform subdivision into n chords deviates by at most |p0 - 2p1 + p2| / (4 n^2).
        let ddx = x0 - 2 * cx + x2;
        let ddy = y0 - 2 * cy + y2;
        let dd = ((ddx * ddx) as u64)
            .saturating_add((ddy * ddy) as u64)
            .isqrt() as i64;
        let n = ((dd / (4 * FLATTEN_TOLERANCE)) as u64).isqrt() as i64 + 1;
        let n = n.clamp(1, MAX_QUAD_SEGMENTS);
        let nn = n * n;
        for i in 1..=n {
            let (px, py) = if i == n {
                (x2, y2)
            } else {
                let a = (n - i) * (n - i);
                let b = 2 * i * (n - i);
                let c = i * i;
                (
                    div_round(x0 * a + cx * b + x2 * c, nn),
                    div_round(y0 * a + cy * b + y2 * c, nn),
                )
            };
            self.push(self.cur.0, self.cur.1, px, py);
            self.cur = (px, py);
        }
    }

    /// Closes the current contour with a straight line back to its start.
    pub(crate) fn close(&mut self) {
        if self.open {
            let (sx, sy) = self.start;
            self.push(self.cur.0, self.cur.1, sx, sy);
            self.cur = self.start;
            self.open = false;
        }
    }

    /// Pixel bounding box of all segments (`None` when empty).
    pub(crate) fn bounds(&self) -> Option<IRect> {
        bounds_of(&self.lines)
    }
}

/// x of the segment at height `y` (between its endpoints), rounded.
#[inline]
fn x_at(l: &Line, y: i64) -> i64 {
    if y == l.y0 {
        l.x0
    } else if y == l.y1 {
        l.x1
    } else {
        l.x0 + div_round((y - l.y0) * (l.x1 - l.x0), l.y1 - l.y0)
    }
}

/// y of the segment at `x` (between its endpoints, `x0 != x1`), rounded.
#[inline]
fn y_at(l: &Line, x: i64) -> i64 {
    if x == l.x0 {
        l.y0
    } else if x == l.x1 {
        l.y1
    } else {
        l.y0 + div_round((x - l.x0) * (l.y1 - l.y0), l.x1 - l.x0)
    }
}

/// Clips `l` horizontally to `[left, right]`: parts left of `left` become vertical segments
/// on `left` (they still contribute winding), parts right of `right` are dropped (they only
/// affect pixels outside). Output x is relative to `left`.
fn clip_x(l: &Line, left: i64, right: i64, out: &mut Vec<Line>) {
    let mut ts: [i64; 2] = [0; 2];
    let mut n = 0;
    let (lo, hi) = (l.x0.min(l.x1), l.x0.max(l.x1));
    // Split points (by x) strictly inside the segment, in order along the segment.
    for b in [left, right] {
        if lo < b && b < hi {
            ts[n] = b;
            n += 1;
        }
    }
    if n == 2 && l.x0 > l.x1 {
        ts.swap(0, 1);
    }
    let mut ax = l.x0;
    let mut ay = l.y0;
    let splits = ts.iter().take(n).map(|&x| (x, y_at(l, x)));
    for (bx, by) in splits.chain(core::iter::once((l.x1, l.y1))) {
        if ay != by {
            let mid2 = ax + bx; // twice the midpoint
            if mid2 <= 2 * left {
                out.push(Line {
                    x0: 0,
                    y0: ay,
                    x1: 0,
                    y1: by,
                });
            } else if mid2 < 2 * right {
                out.push(Line {
                    x0: ax.clamp(left, right) - left,
                    y0: ay,
                    x1: bx.clamp(left, right) - left,
                    y1: by,
                });
            }
        }
        ax = bx;
        ay = by;
    }
}

/// Reusable buffers for [`fill`].
#[derive(Default)]
pub(crate) struct Scratch {
    clipped: Vec<Line>,
    cover: Vec<i32>,
    area: Vec<i32>,
    row: Vec<u8>,
}

/// Fills `lines` (nonzero rule) inside `clip` and calls `sink(y, x0, coverage)` for each row
/// of the clipped bounding box, with one coverage byte per pixel starting at `x0`.
pub(crate) fn fill(
    lines: &[Line],
    clip: IRect,
    scratch: &mut Scratch,
    mut sink: impl FnMut(i32, i32, &[u8]),
) {
    let Some(bb) = bounds_of(lines) else {
        return;
    };
    let r = bb.intersect(&clip);
    if r.is_empty() {
        return;
    }
    let w = (r.x1 - r.x0) as usize;
    let left = r.x0 as i64 * SUB;
    let right = r.x1 as i64 * SUB;
    scratch.clipped.clear();
    for l in lines {
        clip_x(l, left, right, &mut scratch.clipped);
    }
    let stride = w + 2;
    scratch.cover.clear();
    scratch.cover.resize(stride * BAND, 0);
    scratch.area.clear();
    scratch.area.resize(stride * BAND, 0);
    scratch.row.clear();
    scratch.row.resize(w, 0);

    let mut band_y = r.y0;
    while band_y < r.y1 {
        let band_end = (band_y + BAND as i32).min(r.y1);
        let top = band_y as i64 * SUB;
        let bottom = band_end as i64 * SUB;
        scratch.cover.iter_mut().for_each(|v| *v = 0);
        scratch.area.iter_mut().for_each(|v| *v = 0);
        for l in &scratch.clipped {
            accumulate(
                l,
                top,
                bottom,
                band_y,
                stride,
                &mut scratch.cover,
                &mut scratch.area,
            );
        }
        for row in 0..(band_end - band_y) as usize {
            let base = row * stride;
            let (Some(cover), Some(area)) = (
                scratch.cover.get(base..base + w),
                scratch.area.get(base..base + w),
            ) else {
                break;
            };
            let mut acc: i64 = 0;
            for ((out, &c), &a) in scratch.row.iter_mut().zip(cover).zip(area) {
                acc += c as i64;
                let v = ((acc << (SUB_BITS + 1)) - a as i64).abs().min(FULL);
                *out = ((v * 255 + FULL / 2) / FULL) as u8;
            }
            sink(band_y + row as i32, r.x0, &scratch.row);
        }
        band_y = band_end;
    }
}

fn bounds_of(lines: &[Line]) -> Option<IRect> {
    let first = lines.first()?;
    let (mut x0, mut y0, mut x1, mut y1) = (first.x0, first.y0, first.x0, first.y0);
    for l in lines {
        x0 = x0.min(l.x0).min(l.x1);
        x1 = x1.max(l.x0).max(l.x1);
        y0 = y0.min(l.y0).min(l.y1);
        y1 = y1.max(l.y0).max(l.y1);
    }
    Some(IRect {
        x0: (x0 >> SUB_BITS) as i32,
        y0: (y0 >> SUB_BITS) as i32,
        x1: ((x1 + SUB - 1) >> SUB_BITS) as i32,
        y1: ((y1 + SUB - 1) >> SUB_BITS) as i32,
    })
}

/// Adds the part of `l` (x relative to the band's left edge) between sub-pixel heights `top`
/// and `bottom` to the band's cells.
fn accumulate(
    l: &Line,
    top: i64,
    bottom: i64,
    band_y: i32,
    stride: usize,
    cover: &mut [i32],
    area: &mut [i32],
) {
    let (seg, dir) = if l.y0 < l.y1 {
        (*l, 1i64)
    } else {
        (
            Line {
                x0: l.x1,
                y0: l.y1,
                x1: l.x0,
                y1: l.y0,
            },
            -1i64,
        )
    };
    let ys = seg.y0.max(top);
    let ye = seg.y1.min(bottom);
    if ys >= ye {
        return;
    }
    let mut add = |row: usize, cell: i64, dy: i64, fx_sum: i64| {
        let Ok(cell) = usize::try_from(cell) else {
            return;
        };
        if cell >= stride {
            return;
        }
        let i = row * stride + cell;
        if let (Some(c), Some(a)) = (cover.get_mut(i), area.get_mut(i)) {
            *c = c.wrapping_add((dir * dy) as i32);
            *a = a.wrapping_add((dir * dy * fx_sum) as i32);
        }
    };
    let first_row = ys >> SUB_BITS;
    let last_row = (ye - 1) >> SUB_BITS;
    for row_abs in first_row..=last_row {
        let row_top = row_abs * SUB;
        let ry0 = ys.max(row_top);
        let ry1 = ye.min(row_top + SUB);
        if ry0 >= ry1 {
            continue;
        }
        let row = (row_abs - band_y as i64) as usize;
        let xa = x_at(&seg, ry0);
        let xb = x_at(&seg, ry1);
        let fy0 = ry0 - row_top;
        let fy1 = ry1 - row_top;
        let ca = xa >> SUB_BITS;
        let cb = xb >> SUB_BITS;
        if ca == cb {
            add(row, ca, fy1 - fy0, (xa - ca * SUB) + (xb - ca * SUB));
            continue;
        }
        // y within the row where the segment crosses vertical line `x`.
        let cross = |x: i64| fy0 + div_round((x - xa) * (fy1 - fy0), xb - xa);
        let (mut x, mut y, mut c) = (xa, fy0, ca);
        if xb > xa {
            while c < cb {
                let bx = (c + 1) * SUB;
                let by = cross(bx);
                add(row, c, by - y, (x - c * SUB) + SUB);
                x = bx;
                y = by;
                c += 1;
            }
        } else {
            while c > cb {
                let bx = c * SUB;
                let by = cross(bx);
                add(row, c, by - y, x - c * SUB);
                x = bx;
                y = by;
                c -= 1;
            }
        }
        add(row, cb, fy1 - y, (x - cb * SUB) + (xb - cb * SUB));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect_lines(x0: i64, y0: i64, x1: i64, y1: i64) -> Lines {
        let mut l = Lines::default();
        l.move_to(x0, y0);
        l.line_to(x1, y0);
        l.line_to(x1, y1);
        l.line_to(x0, y1);
        l.close();
        l
    }

    fn render(l: &Lines, clip: IRect) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        fill(&l.lines, clip, &mut Scratch::default(), |_, _, row| {
            out.push(row.to_vec())
        });
        out
    }

    #[test]
    fn div_round_handles_both_signs() {
        assert_eq!(div_round(-32768, -256), 128);
        assert_eq!(div_round(32768, -256), -128);
        assert_eq!(div_round(-32768, 256), -128);
        assert_eq!(div_round(384, 256), 2);
        assert_eq!(div_round(-384, 256), -1);
        assert_eq!(div_round(384, -256), -1);
        assert_eq!(div_round(-383, -256), 1);
    }

    #[test]
    fn pixel_aligned_square_is_solid() {
        let l = rect_lines(256, 256, 3 * 256, 3 * 256);
        let rows = render(
            &l,
            IRect {
                x0: 0,
                y0: 0,
                x1: 10,
                y1: 10,
            },
        );
        assert_eq!(rows, vec![vec![255, 255], vec![255, 255]]);
    }

    #[test]
    fn half_pixel_edge_is_half() {
        let l = rect_lines(128, 0, 2 * 256 + 128, 256);
        let rows = render(
            &l,
            IRect {
                x0: 0,
                y0: 0,
                x1: 10,
                y1: 10,
            },
        );
        assert_eq!(rows, vec![vec![128, 255, 128]]);
    }

    #[test]
    fn winding_direction_does_not_matter() {
        let mut a = Lines::default();
        a.move_to(100, 50);
        a.line_to(900, 300);
        a.line_to(300, 800);
        a.close();
        let mut b = Lines::default();
        b.move_to(100, 50);
        b.line_to(300, 800);
        b.line_to(900, 300);
        b.close();
        let clip = IRect {
            x0: 0,
            y0: 0,
            x1: 8,
            y1: 8,
        };
        assert_eq!(render(&a, clip), render(&b, clip));
    }

    #[test]
    fn clipping_left_keeps_winding() {
        let l = rect_lines(-1000 * 256, 0, 4 * 256, 256);
        let rows = render(
            &l,
            IRect {
                x0: 0,
                y0: 0,
                x1: 2,
                y1: 1,
            },
        );
        assert_eq!(rows, vec![vec![255, 255]]);
    }

    #[test]
    fn huge_coordinates_do_not_blow_up() {
        let mut l = Lines::default();
        l.move_to(i64::MIN / 2, i64::MIN / 2);
        l.quad_to(i64::MAX / 2, 0, 0, i64::MAX / 2);
        l.line_to(i64::MAX / 2, i64::MIN / 2);
        l.close();
        let rows = render(
            &l,
            IRect {
                x0: 0,
                y0: 0,
                x1: 16,
                y1: 16,
            },
        );
        assert_eq!(rows.len(), 16);
    }
}
