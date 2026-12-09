//! Projective warps of a layer (`Item::PushTransform`, CSS Transforms 2): the content of a
//! 3D-transformed stacking context is drawn flat into a layer, then each target pixel inside
//! the warped quad is mapped back through the inverse homography and sampled bilinearly from
//! the layer (which also anti-aliases the quad's edges). Points with a projective divisor
//! `w <= 0` lie behind the viewer and are not drawn.
//!
//! The matrices are `f64`, built and applied with `+`, `-`, `*` and `/` only (no fused
//! multiply-add), which IEEE 754 rounds the same way everywhere: the pixels stay identical on
//! every OS and CPU. Sampling and blending are integer.

use crate::canvas::{Canvas, blend, usable};
use crate::coverage::IRect;

/// Smallest divisor `w` treated as in front of the viewer.
const MIN_W: f64 = 1e-6;

/// Largest coordinate a bounding box may reach (keeps every `i32` conversion exact).
const MAX_COORD: f64 = (1u32 << 28) as f64;

/// `m` applied to `(x, y, 1)`: the homogeneous `(x', y', w)`.
fn apply(m: &[f64; 9], x: f64, y: f64) -> (f64, f64, f64) {
    (
        m[0] * x + m[1] * y + m[2],
        m[3] * x + m[4] * y + m[5],
        m[6] * x + m[7] * y + m[8],
    )
}

/// The inverse of a 3x3 matrix, `None` when it is singular or not finite.
pub(crate) fn invert(m: &[f64; 9]) -> Option<[f64; 9]> {
    let c0 = m[4] * m[8] - m[5] * m[7];
    let c1 = m[5] * m[6] - m[3] * m[8];
    let c2 = m[3] * m[7] - m[4] * m[6];
    let det = m[0] * c0 + m[1] * c1 + m[2] * c2;
    if !det.is_finite() || det == 0.0 {
        return None;
    }
    let inv = [
        c0 / det,
        (m[2] * m[7] - m[1] * m[8]) / det,
        (m[1] * m[5] - m[2] * m[4]) / det,
        c1 / det,
        (m[0] * m[8] - m[2] * m[6]) / det,
        (m[2] * m[3] - m[0] * m[5]) / det,
        c2 / det,
        (m[1] * m[6] - m[0] * m[7]) / det,
        (m[0] * m[4] - m[1] * m[3]) / det,
    ];
    inv.iter().all(|v| v.is_finite()).then_some(inv)
}

/// `T(dx, dy) · m · T(-dx, -dy)`: `m` for coordinates shifted by (`dx`, `dy`) px.
pub(crate) fn conjugate(m: &[f64; 9], dx: f64, dy: f64) -> [f64; 9] {
    // T(-d) on the right: the third column picks up -dx * col0 - dy * col1.
    let mut r = *m;
    for row in 0..3 {
        r[row * 3 + 2] = m[row * 3 + 2] - dx * m[row * 3] - dy * m[row * 3 + 1];
    }
    // T(d) on the left: rows 0 and 1 gain dx (dy) times row 2.
    for c in 0..3 {
        r[c] += dx * r[6 + c];
        r[3 + c] += dy * r[6 + c];
    }
    r
}

/// Pixel box (rounded out) of a set of points, `None` if there are none or one is not
/// finite.
fn bbox(points: &[(f64, f64)], grow: f64) -> Option<IRect> {
    if points.is_empty() {
        return None;
    }
    let mut b = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for &(x, y) in points {
        if !(x.is_finite() && y.is_finite()) {
            return None;
        }
        b = (b.0.min(x), b.1.min(y), b.2.max(x), b.3.max(y));
    }
    let c = |v: f64| v.clamp(-MAX_COORD, MAX_COORD) as i32;
    Some(IRect {
        x0: c((b.0 - grow).floor()),
        y0: c((b.1 - grow).floor()),
        x1: c((b.2 + grow).ceil()),
        y1: c((b.3 + grow).ceil()),
    })
}

/// Pixel box of where rectangle `r` lands under `m`, the part behind the viewer cut off
/// (the quad clipped to `w >= MIN_W` before the divide).
pub(crate) fn forward_box(m: &[f64; 9], r: &IRect) -> IRect {
    if r.is_empty() {
        return IRect::default();
    }
    let corners = [
        (f64::from(r.x0), f64::from(r.y0)),
        (f64::from(r.x1), f64::from(r.y0)),
        (f64::from(r.x1), f64::from(r.y1)),
        (f64::from(r.x0), f64::from(r.y1)),
    ];
    let h: Vec<(f64, f64, f64)> = corners.iter().map(|&(x, y)| apply(m, x, y)).collect();
    // Sutherland-Hodgman against the plane w = MIN_W.
    let mut kept: Vec<(f64, f64)> = Vec::with_capacity(8);
    for i in 0..4 {
        let a = h[i];
        let b = h[(i + 1) % 4];
        let (ina, inb) = (a.2 >= MIN_W, b.2 >= MIN_W);
        if ina {
            kept.push((a.0 / a.2, a.1 / a.2));
        }
        if ina != inb {
            let t = (MIN_W - a.2) / (b.2 - a.2);
            let x = a.0 + (b.0 - a.0) * t;
            let y = a.1 + (b.1 - a.1) * t;
            kept.push((x / MIN_W, y / MIN_W));
        }
    }
    bbox(&kept, 1.0).unwrap_or_default()
}

/// Pixel box of the content area whose image covers `clip` (grown by 2 px for the bilinear
/// footprint), `None` when part of `clip` lies beyond the horizon (the area is unbounded).
pub(crate) fn inverse_box(m: &[f64; 9], inv: &[f64; 9], clip: &IRect) -> Option<IRect> {
    if clip.is_empty() {
        return Some(IRect::default());
    }
    let mut pts = Vec::with_capacity(4);
    for (x, y) in [
        (clip.x0, clip.y0),
        (clip.x1, clip.y0),
        (clip.x1, clip.y1),
        (clip.x0, clip.y1),
    ] {
        let (u, v, s) = apply(inv, f64::from(x), f64::from(y));
        if s == 0.0 {
            return None;
        }
        let (u, v) = (u / s, v / s);
        if apply(m, u, v).2 < MIN_W {
            return None;
        }
        pts.push((u, v));
    }
    bbox(&pts, 2.0)
}

/// The premultiplied pixel of `c` at (`x`, `y`) (pixel centers at half-integers already
/// removed: (0, 0) is the center of pixel 0), bilinear with transparent outside.
fn sample(c: &Canvas, w: usize, rows: usize, x: f64, y: f64) -> u32 {
    if !(x > -1.0 && y > -1.0 && x < w as f64 && y < rows as f64) {
        return 0;
    }
    let fx = (x * 256.0).floor() as i64;
    let fy = (y * 256.0).floor() as i64;
    let (x0, y0) = (fx >> 8, fy >> 8);
    let (ax, ay) = ((fx & 255) as u32, (fy & 255) as u32);
    let at = |i: i64, j: i64| -> u32 {
        if i < 0 || j < 0 || i as usize >= w || j as usize >= rows {
            return 0;
        }
        c.pixels
            .get(j as usize * c.width as usize + i as usize)
            .copied()
            .unwrap_or(0)
    };
    let p = [
        at(x0, y0),
        at(x0 + 1, y0),
        at(x0, y0 + 1),
        at(x0 + 1, y0 + 1),
    ];
    if p == [0; 4] {
        return 0;
    }
    let wt = [
        (256 - ax) * (256 - ay),
        ax * (256 - ay),
        (256 - ax) * ay,
        ax * ay,
    ];
    let mut out = 0u32;
    for shift in [24u32, 16, 8, 0] {
        let mut v = 0u32;
        for k in 0..4 {
            v += ((p[k] >> shift) & 0xFF) * wt[k];
        }
        out |= ((v + 32768) >> 16).min(255) << shift;
    }
    out
}

/// Draws `layer` (its pixel (0, 0) at frame pixel (`lx`, `ly`)) warped by `m` onto `dst`
/// (its pixel (0, 0) at frame pixel (`dx`, `dy`)) with `opacity`, inside `clip` (frame
/// pixels).
#[allow(clippy::too_many_arguments)]
pub(crate) fn compose(
    dst: &mut Canvas,
    dx: i32,
    dy: i32,
    layer: &Canvas,
    lx: i32,
    ly: i32,
    m: &[f64; 9],
    opacity: u8,
    clip: IRect,
) {
    let Some(inv) = invert(m) else {
        return;
    };
    let (lw, lrows) = usable(layer);
    let src = IRect {
        x0: lx,
        y0: ly,
        x1: lx.saturating_add(lw as i32),
        y1: ly.saturating_add(lrows as i32),
    };
    let (w, rows) = usable(dst);
    let canvas = IRect {
        x0: dx,
        y0: dy,
        x1: dx.saturating_add(w as i32),
        y1: dy.saturating_add(rows as i32),
    };
    let area = forward_box(m, &src).intersect(&clip).intersect(&canvas);
    if area.is_empty() || opacity == 0 {
        return;
    }
    let a = u32::from(opacity);
    let (ox, oy) = (f64::from(lx) + 0.5, f64::from(ly) + 0.5);
    let stride = dst.width as usize;
    for y in area.y0..area.y1 {
        let fy = f64::from(y) + 0.5;
        let row = (y - dy) as usize * stride;
        for x in area.x0..area.x1 {
            let fx = f64::from(x) + 0.5;
            let (u, v, s) = apply(&inv, fx, fy);
            if s == 0.0 {
                continue;
            }
            let (u, v) = (u / s, v / s);
            // Behind the viewer: no point of the plane shows here.
            if apply(m, u, v).2 < MIN_W {
                continue;
            }
            let p = sample(layer, lw, lrows, u - ox, v - oy);
            if p == 0 {
                continue;
            }
            if let Some(d) = dst.pixels.get_mut(row + (x - dx) as usize) {
                *d = blend(*d, p, a);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invert_and_conjugate() {
        let m = [2.0, 0.5, 3.0, -1.0, 1.0, 4.0, 0.001, 0.002, 1.0];
        let inv = invert(&m).unwrap();
        let (x, y, w) = apply(&m, 7.0, -3.0);
        let (u, v, s) = apply(&inv, x / w, y / w);
        assert!((u / s - 7.0).abs() < 1e-9 && (v / s + 3.0).abs() < 1e-9);
        assert!(invert(&[1.0, 2.0, 3.0, 2.0, 4.0, 6.0, 0.0, 0.0, 1.0]).is_none());
        // Conjugating by a shift moves the fixed point with it.
        let c = conjugate(&m, 10.0, 20.0);
        let (x0, y0, w0) = apply(&m, 1.0, 2.0);
        let (x1, y1, w1) = apply(&c, 11.0, 22.0);
        assert!((x1 / w1 - (x0 / w0 + 10.0)).abs() < 1e-9);
        assert!((y1 / w1 - (y0 / w0 + 20.0)).abs() < 1e-9);
    }

    #[test]
    fn behind_the_viewer_is_cut() {
        // w = 1 - x / 100: the right part of a 200 px wide rectangle is behind the viewer.
        let m = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, -0.01, 0.0, 1.0];
        let b = forward_box(
            &m,
            &IRect {
                x0: 0,
                y0: 0,
                x1: 200,
                y1: 10,
            },
        );
        assert_eq!((b.x0, b.y0), (-1, -1));
        assert!(b.x1 > 1000);
        let inv = invert(&m).unwrap();
        let clip = IRect {
            x0: 0,
            y0: 0,
            x1: 50,
            y1: 10,
        };
        assert!(inverse_box(&m, &inv, &clip).is_some());
    }
}
