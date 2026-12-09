//! Rounded rectangles, gradients and box shadows (modern-css design §5).
//!
//! Everything here is integer arithmetic like the rest of the rasterizer: corner arcs are
//! flattened from a fixed cosine table, gradient positions are 1/65536 of the gradient line
//! (or ray) with an integer square root for radial gradients, and shadows are blurred with
//! three integer box blurs (the usual approximation of a Gaussian with σ = blur / 2).
//! Memory is bounded: a shadow's mask covers at most the clip grown by the blur, and is skipped
//! above [`MAX_MASK_PIXELS`].

use resincore_paint::{GradientPaint, Rect, Rgba};

use crate::canvas::{Canvas, blend, premultiply, usable};
use crate::coverage::{self, IRect, Lines, Scratch};

/// Largest shadow mask, in pixels.
pub const MAX_MASK_PIXELS: usize = 1 << 23;
/// Steps per quarter ellipse when flattening a corner.
const ARC_STEPS: usize = 16;
/// `cos(k * 90° / 16)` for `k = 0..=16`, in 1/65536.
const COS: [i64; ARC_STEPS + 1] = [
    65536, 65220, 64277, 62714, 60547, 57798, 54491, 50660, 46341, 41576, 36410, 30893, 25080,
    19024, 12785, 6424, 0,
];
/// Entries of a gradient's color table.
const LUT: usize = 1024;

/// Corner radii `[tl.x, tl.y, tr.x, tr.y, br.x, br.y, bl.x, bl.y]` of `rect`, scaled down so
/// that adjacent radii fit their side (CSS Backgrounds 3 §5.5).
pub(crate) fn fit_radii(rect: &Rect, radii: &[i32; 8]) -> [i64; 8] {
    let r: [i64; 8] = radii.map(|v| i64::from(v.max(0)));
    let (w, h) = (i64::from(rect.width.max(0)), i64::from(rect.height.max(0)));
    // Smallest ratio side / (sum of the radii on it), as a fraction num/den.
    let mut num = 1i64;
    let mut den = 1i64;
    for (len, a, b) in [
        (w, r[0], r[2]),
        (h, r[3], r[5]),
        (w, r[4], r[6]),
        (h, r[7], r[1]),
    ] {
        let sum = a + b;
        if sum > 0 && len * den < sum * num {
            num = len;
            den = sum;
        }
    }
    r.map(|v| v * num / den.max(1))
}

/// Appends the outline of `rect` with corner radii `r` (from [`fit_radii`]) to `out` as one
/// closed contour, clockwise on screen, or counterclockwise with `reverse`.
pub(crate) fn rounded_contour(rect: &Rect, r: &[i64; 8], reverse: bool, out: &mut Lines) {
    let corners = corner_points(rect, r);
    let mut pts: Vec<(i64, i64)> = corners.into_iter().flatten().collect();
    if reverse {
        pts.reverse();
    }
    polygon(pts, out);
}

/// The corners of `rect` with radii `r` (from [`fit_radii`]), clockwise on screen from the
/// top right: each one point (a square corner) or `ARC_STEPS + 1` points along its arc, from
/// the side before it to the side after it (top right: from the top side to the right one).
fn corner_points(rect: &Rect, r: &[i64; 8]) -> [Vec<(i64, i64)>; 4] {
    let (x0, y0) = (i64::from(rect.x), i64::from(rect.y));
    let (x1, y1) = (
        x0 + i64::from(rect.width.max(0)),
        y0 + i64::from(rect.height.max(0)),
    );
    // Corners: (center, radii, start quadrant); angles grow clockwise on screen (y down).
    let corners = [
        (x1 - r[2], y0 + r[3], r[2], r[3], 3usize),
        (x1 - r[4], y1 - r[5], r[4], r[5], 0),
        (x0 + r[6], y1 - r[7], r[6], r[7], 1),
        (x0 + r[0], y0 + r[1], r[0], r[1], 2),
    ];
    corners.map(|(cx, cy, rx, ry, q)| {
        if rx == 0 || ry == 0 {
            return vec![(cx, cy)];
        }
        (0..=ARC_STEPS)
            .map(|k| {
                // Angle q * 90° + k * 90° / 16: (cos, sin) from the table.
                let (c, sn) = (COS[k], COS[ARC_STEPS - k]);
                let (c, sn) = match q {
                    0 => (c, sn),
                    1 => (-sn, c),
                    2 => (-c, -sn),
                    _ => (sn, -c),
                };
                (cx + rx * c / 65536, cy + ry * sn / 65536)
            })
            .collect()
    })
}

/// Appends the closed polygon `pts` (1/64 px) to `out`.
fn polygon(pts: impl IntoIterator<Item = (i64, i64)>, out: &mut Lines) {
    // 1/64 px to the coverage unit (1/256 px).
    let s = |v: i64| v * 4;
    let mut first = true;
    for (x, y) in pts {
        if first {
            out.move_to(s(x), s(y));
            first = false;
        } else {
            out.line_to(s(x), s(y));
        }
    }
    if !first {
        out.close();
    }
}

/// Fills `rect` rounded by `radii` with `color`.
pub(crate) fn fill_rounded(
    target: &mut Canvas,
    rect: &Rect,
    radii: &[i32; 8],
    color: Rgba,
    clip: IRect,
    lines: &mut Lines,
    scratch: &mut Scratch,
) {
    if rect.is_empty() || color.a == 0 {
        return;
    }
    lines.clear();
    rounded_contour(rect, &fit_radii(rect, radii), false, lines);
    crate::raster::fill_lines(target, &lines.lines, premultiply(color), clip, scratch);
}

/// A ring: `rect` rounded by `radii` minus its inside shrunk by `widths` (top, right, bottom,
/// left), each side in its own color. Sides meet along the line from the outer corner to the
/// inner one (CSS Backgrounds 3 §4.4): on a rounded corner, at the arc angle whose tangent is
/// the ratio of the two widths.
#[allow(clippy::too_many_arguments)]
pub(crate) fn rounded_border(
    target: &mut Canvas,
    rect: &Rect,
    radii: &[i32; 8],
    widths: &[i32; 4],
    colors: &[Rgba; 4],
    clip: IRect,
    lines: &mut Lines,
    scratch: &mut Scratch,
) {
    let visible = |i: usize| colors[i].a != 0 && widths[i] > 0;
    let Some(first) = (0..4).find(|&i| visible(i)) else {
        return;
    };
    if rect.is_empty() {
        return;
    }
    let outer = fit_radii(rect, radii);
    let w: [i64; 4] = widths.map(|v| i64::from(v.max(0)));
    let (rw, rh) = (i64::from(rect.width), i64::from(rect.height));
    let inner = Rect {
        x: rect.x.saturating_add(w[3].min(rw) as i32),
        y: rect.y.saturating_add(w[0].min(rh) as i32),
        width: (rw - w[1] - w[3]).max(0) as i32,
        height: (rh - w[0] - w[2]).max(0) as i32,
    };
    let ir = [
        (outer[0] - w[3]).max(0),
        (outer[1] - w[0]).max(0),
        (outer[2] - w[1]).max(0),
        (outer[3] - w[0]).max(0),
        (outer[4] - w[1]).max(0),
        (outer[5] - w[2]).max(0),
        (outer[6] - w[3]).max(0),
        (outer[7] - w[2]).max(0),
    ];
    if (0..4).all(|i| !visible(i) || colors[i] == colors[first]) {
        // One color: the whole ring at once.
        lines.clear();
        rounded_contour(rect, &outer, false, lines);
        if !inner.is_empty() {
            rounded_contour(&inner, &ir, true, lines);
        }
        let color = premultiply(colors[first]);
        crate::raster::fill_lines(target, &lines.lines, color, clip, scratch);
        return;
    }
    let ir = if inner.is_empty() { [0; 8] } else { ir };
    let oc = corner_points(rect, &outer);
    let ic = corner_points(&inner, &ir);
    // Corner `i` lies between side `i` (before it, clockwise) and side `i + 1` (after it).
    // Its split is the first arc step `k` (angle φ = k · 90° / 16 from the side before) where
    // w_after · sin φ ≥ w_before · cos φ.
    let split: [usize; 4] = std::array::from_fn(|i| {
        let (before, after) = (w[i], w[(i + 1) % 4]);
        (0..=ARC_STEPS)
            .find(|&k| after * COS[ARC_STEPS - k] >= before * COS[k])
            .unwrap_or(ARC_STEPS)
    });
    let at = |pts: &Vec<(i64, i64)>, k: usize| k.min(pts.len() - 1);
    for a in 0..4 {
        let b = (a + 1) % 4;
        // The side between corners `a` and `b`.
        let side = b;
        if !visible(side) {
            continue;
        }
        let (ka_o, kb_o) = (at(&oc[a], split[a]), at(&oc[b], split[b]));
        let (ka_i, kb_i) = (at(&ic[a], split[a]), at(&ic[b], split[b]));
        let pts = oc[a][ka_o..]
            .iter()
            .chain(&oc[b][..=kb_o])
            .chain(ic[b][..=kb_i].iter().rev())
            .chain(ic[a][ka_i..].iter().rev())
            .copied();
        lines.clear();
        polygon(pts, lines);
        let color = premultiply(colors[side]);
        crate::raster::fill_lines(target, &lines.lines, color, clip, scratch);
    }
}

/// Premultiplied color table of a gradient over `[first, last]` stop positions.
struct Table {
    first: i64,
    span: i64,
    repeating: bool,
    lut: Vec<u32>,
}

impl Table {
    fn new(g: &GradientPaint) -> Option<Table> {
        let stops = &g.stops;
        let (first, last) = (i64::from(stops.first()?.0), i64::from(stops.last()?.0));
        let span = last - first;
        let pm: Vec<(i64, [i64; 4])> = stops
            .iter()
            .map(|(p, c)| {
                let a = i64::from(c.a);
                (
                    i64::from(*p),
                    [
                        a,
                        i64::from(c.r) * a / 255,
                        i64::from(c.g) * a / 255,
                        i64::from(c.b) * a / 255,
                    ],
                )
            })
            .collect();
        let at = |t: i64| -> u32 {
            let i = pm.iter().rposition(|(p, _)| *p <= t).unwrap_or(0);
            let (p0, c0) = pm[i];
            let Some(&(p1, c1)) = pm.get(i + 1) else {
                return pack(c0);
            };
            if p1 <= p0 {
                return pack(c1);
            }
            let f = ((t - p0) * 65536 / (p1 - p0)).clamp(0, 65536);
            let mut c = [0i64; 4];
            for k in 0..4 {
                c[k] = c0[k] + (c1[k] - c0[k]) * f / 65536;
            }
            pack(c)
        };
        let lut = if span <= 0 {
            vec![at(last); 1]
        } else {
            (0..LUT as i64)
                .map(|i| at(first + span * i / (LUT as i64 - 1)))
                .collect()
        };
        Some(Table {
            first,
            span,
            repeating: g.repeating,
            lut,
        })
    }

    fn color(&self, t: i64) -> u32 {
        if self.span <= 0 {
            return self.lut[0];
        }
        let mut d = t - self.first;
        if self.repeating {
            d = d.rem_euclid(self.span);
        }
        let i = (d.clamp(0, self.span) * (LUT as i64 - 1) / self.span) as usize;
        self.lut[i.min(LUT - 1)]
    }
}

fn pack(c: [i64; 4]) -> u32 {
    let ch = |v: i64| v.clamp(0, 255) as u32;
    let a = ch(c[0]);
    (a << 24) | (ch(c[1]).min(a) << 16) | (ch(c[2]).min(a) << 8) | ch(c[3]).min(a)
}

/// Integer square root of a non-negative `v`.
fn isqrt(v: u128) -> u128 {
    if v < 2 {
        return v;
    }
    let mut x = (v as f64).sqrt() as u128;
    // Correct the float estimate exactly (deterministic whatever the FPU did).
    while x * x > v {
        x -= 1;
    }
    while (x + 1) * (x + 1) <= v {
        x += 1;
    }
    x
}

/// Fills `rect` (rounded by `radii`) with gradient `g`, whose geometry is relative to the
/// rect's origin.
#[allow(clippy::too_many_arguments)]
pub(crate) fn fill_gradient(
    target: &mut Canvas,
    rect: &Rect,
    radii: &[i32; 8],
    g: &GradientPaint,
    clip: IRect,
    lines: &mut Lines,
    scratch: &mut Scratch,
) {
    if rect.is_empty() {
        return;
    }
    let Some(table) = Table::new(g) else { return };
    lines.clear();
    rounded_contour(rect, &fit_radii(rect, radii), false, lines);
    let [a, b, c, d] = g.geom.map(i64::from);
    let (ox, oy) = (i64::from(rect.x), i64::from(rect.y));
    let [tx, ty, tw, th] = g.tile.map(i64::from);
    // A point of a tiled gradient in the tile that `geom` describes.
    let wrap = |v: i64, t0: i64, period: i64| {
        if period > 0 {
            t0 + (v - t0).rem_euclid(period)
        } else {
            v
        }
    };
    // Position (1/65536 of the line or ray) of the pixel center (px, py) in 1/64 px.
    let t_at = |px: i64, py: i64| -> i64 {
        let (x, y) = (wrap(px - ox, tx, tw), wrap(py - oy, ty, th));
        if g.radial {
            if c <= 0 || d <= 0 {
                return i64::MAX / 4;
            }
            let u = i128::from(x - a) * 65536 / i128::from(c);
            let v = i128::from(y - b) * 65536 / i128::from(d);
            let sq = (u * u + v * v) as u128;
            isqrt(sq).min(i64::MAX as u128 / 4) as i64
        } else {
            let (dx, dy) = (c - a, d - b);
            let len2 = i128::from(dx) * i128::from(dx) + i128::from(dy) * i128::from(dy);
            if len2 == 0 {
                return 0;
            }
            let dot = i128::from(x - a) * i128::from(dx) + i128::from(y - b) * i128::from(dy);
            (dot * 65536 / len2).clamp(i128::from(i64::MIN / 4), i128::from(i64::MAX / 4)) as i64
        }
    };
    let stride = target.width as usize;
    let pixels = &mut target.pixels;
    coverage::fill(&lines.lines, clip, scratch, |y, x0, row| {
        let start = y as usize * stride + x0 as usize;
        let Some(dst) = pixels.get_mut(start..start + row.len()) else {
            return;
        };
        let py = i64::from(y) * 64 + 32;
        for (i, (dp, &cov)) in dst.iter_mut().zip(row).enumerate() {
            if cov == 0 {
                continue;
            }
            let px = (i64::from(x0) + i as i64) * 64 + 32;
            let src = table.color(t_at(px, py));
            if src != 0 {
                *dp = blend(*dp, src, u32::from(cov));
            }
        }
    });
}

/// Box blur radius for each of three passes approximating a Gaussian of σ = `blur_px` / 2.
fn box_radius(blur_px: i64) -> usize {
    // Three passes of width w give variance 3 (w² - 1) / 12 = σ².
    let sigma2 = blur_px * blur_px / 4;
    let w = isqrt((4 * sigma2 + 1) as u128) as i64;
    ((w - 1) / 2).max(0) as usize
}

fn blur(mask: &mut [u16], w: usize, h: usize, r: usize, tmp: &mut Vec<u16>) {
    if r == 0 || w == 0 || h == 0 {
        return;
    }
    let n = (2 * r + 1) as u32;
    tmp.clear();
    tmp.resize(w.max(h), 0);
    for _ in 0..3 {
        for row in mask.chunks_mut(w) {
            run(row, r, n, tmp);
        }
        let mut col = vec![0u16; h];
        for x in 0..w {
            for y in 0..h {
                col[y] = mask[y * w + x];
            }
            run(&mut col, r, n, tmp);
            for y in 0..h {
                mask[y * w + x] = col[y];
            }
        }
    }
}

/// One box blur of `v` in place (zero outside).
fn run(v: &mut [u16], r: usize, n: u32, tmp: &mut [u16]) {
    let len = v.len();
    let mut acc: u32 = v.iter().take(r.min(len)).map(|&x| u32::from(x)).sum();
    for i in 0..len {
        if i + r < len {
            acc += u32::from(v[i + r]);
        }
        if i > r {
            acc -= u32::from(v[i - r - 1]);
        }
        if let Some(t) = tmp.get_mut(i) {
            *t = ((acc + n / 2) / n) as u16;
        }
    }
    v.copy_from_slice(&tmp[..len]);
}

/// Rasterizes the rounded rect into `mask` (`size` = `(w, h)` at pixel origin `org`),
/// values 0–255.
fn mask_of(
    rect: &Rect,
    radii: &[i32; 8],
    org: (i32, i32),
    (w, h): (usize, usize),
    mask: &mut [u16],
    lines: &mut Lines,
    scratch: &mut Scratch,
) {
    lines.clear();
    rounded_contour(rect, &fit_radii(rect, radii), false, lines);
    let clip = IRect {
        x0: org.0,
        y0: org.1,
        x1: org.0 + w as i32,
        y1: org.1 + h as i32,
    };
    coverage::fill(&lines.lines, clip, scratch, |y, x0, row| {
        let base = (y - org.1) as usize * w + (x0 - org.0) as usize;
        for (i, &c) in row.iter().enumerate() {
            if let Some(m) = mask.get_mut(base + i) {
                *m = u16::from(c);
            }
        }
    });
}

/// A box shadow (CSS Backgrounds 3 §7.1): the shape `shape` (the border box moved and
/// spread, rounded by `radii`) blurred by `blur` (1/64 px) in `color`, drawn outside the box
/// `outer` (rounded by `outer_radii`), or inside it for `inset` (then `shape` is the padding
/// box moved and shrunk, and the shadow is what lies outside it).
#[allow(clippy::too_many_arguments)]
pub(crate) fn shadow(
    target: &mut Canvas,
    shape: &Rect,
    radii: &[i32; 8],
    blur_64: i32,
    color: Rgba,
    outer: &Rect,
    outer_radii: &[i32; 8],
    inset: bool,
    clip: IRect,
    lines: &mut Lines,
    scratch: &mut Scratch,
) {
    if color.a == 0 {
        return;
    }
    let blur_px = (i64::from(blur_64.max(0)) + 63) / 64;
    let r = box_radius(blur_px.min(1024));
    let grow = (3 * r) as i32 + 1;
    let px = |rc: &Rect| crate::raster::round_rect(rc);
    // The area drawn: around the shape (outer) or the box (inset), within the clip.
    let area = if inset { px(outer) } else { px(shape) };
    let area = IRect {
        x0: area.x0 - grow,
        y0: area.y0 - grow,
        x1: area.x1 + grow,
        y1: area.y1 + grow,
    };
    let (cw, ch) = usable(target);
    let draw = area.intersect(&clip).intersect(&IRect {
        x0: 0,
        y0: 0,
        x1: cw as i32,
        y1: ch as i32,
    });
    if draw.is_empty() {
        return;
    }
    // The mask covers the drawn area plus what the blur pulls in.
    let m = IRect {
        x0: draw.x0 - grow,
        y0: draw.y0 - grow,
        x1: draw.x1 + grow,
        y1: draw.y1 + grow,
    };
    let (w, h) = ((m.x1 - m.x0) as usize, (m.y1 - m.y0) as usize);
    if w.saturating_mul(h) > MAX_MASK_PIXELS || w == 0 || h == 0 {
        return;
    }
    let mut mask = vec![0u16; w * h];
    mask_of(
        shape,
        radii,
        (m.x0, m.y0),
        (w, h),
        &mut mask,
        lines,
        scratch,
    );
    if inset {
        for v in &mut mask {
            *v = 255 - (*v).min(255);
        }
    }
    let mut tmp = Vec::new();
    blur(&mut mask, w, h, r, &mut tmp);
    // The box: the shadow shows outside it (outer) or inside it (inset).
    let mut bx = vec![0u16; w * h];
    mask_of(
        outer,
        outer_radii,
        (m.x0, m.y0),
        (w, h),
        &mut bx,
        lines,
        scratch,
    );
    let src = premultiply(color);
    let stride = target.width as usize;
    for y in draw.y0..draw.y1 {
        let my = (y - m.y0) as usize;
        for x in draw.x0..draw.x1 {
            let mi = my * w + (x - m.x0) as usize;
            let (Some(&a), Some(&b)) = (mask.get(mi), bx.get(mi)) else {
                continue;
            };
            let b = u32::from(b.min(255));
            let keep = if inset { b } else { 255 - b };
            let cov = u32::from(a.min(255)) * keep / 255;
            if cov == 0 {
                continue;
            }
            if let Some(d) = target.pixels.get_mut(y as usize * stride + x as usize) {
                *d = blend(*d, src, cov);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radii_shrink_to_fit() {
        let r = fit_radii(&Rect::new(0, 0, 640, 320), &[6400; 8]);
        assert_eq!(r[0], 160);
        assert_eq!(r[1], 160);
    }

    #[test]
    fn isqrt_is_exact() {
        for v in [0u128, 1, 2, 3, 4, 15, 16, 17, 1 << 40, (1 << 62) + 12345] {
            let s = isqrt(v);
            assert!(s * s <= v && (s + 1) * (s + 1) > v, "{v}");
        }
    }

    #[test]
    fn linear_gradient_ends() {
        let mut c = Canvas::new(10, 1).unwrap();
        let g = GradientPaint {
            radial: false,
            geom: [0, 0, 640, 0],
            repeating: false,
            stops: vec![
                (0, Rgba::new(255, 0, 0, 255)),
                (65536, Rgba::new(0, 0, 255, 255)),
            ],
            tile: [0; 4],
        };
        let clip = IRect {
            x0: 0,
            y0: 0,
            x1: 10,
            y1: 1,
        };
        fill_gradient(
            &mut c,
            &Rect::new(0, 0, 640, 64),
            &[0; 8],
            &g,
            clip,
            &mut Lines::default(),
            &mut Scratch::default(),
        );
        let (_, r0, _, b0) = crate::canvas::unpack(c.pixel(0, 0).unwrap());
        let (_, r9, _, b9) = crate::canvas::unpack(c.pixel(9, 0).unwrap());
        assert!(r0 > 230 && b0 < 25, "{r0} {b0}");
        assert!(b9 > 230 && r9 < 25, "{r9} {b9}");
    }

    /// Each side of a rounded border keeps its own color and width (`border: 1px solid gray;
    /// border-left: 3px solid red; border-radius: 6px`).
    #[test]
    fn rounded_border_colors_each_side() {
        let mut c = Canvas::new(40, 30).unwrap();
        let clip = IRect {
            x0: 0,
            y0: 0,
            x1: 40,
            y1: 30,
        };
        let gray = Rgba::new(128, 128, 128, 255);
        let red = Rgba::new(255, 0, 0, 255);
        let blue = Rgba::new(0, 0, 255, 255);
        rounded_border(
            &mut c,
            &Rect::new(0, 0, 40 * 64, 30 * 64),
            &[6 * 64; 8],
            &[64, 64, 2 * 64, 3 * 64],
            &[gray, gray, blue, red],
            clip,
            &mut Lines::default(),
            &mut Scratch::default(),
        );
        let px = |x, y| crate::canvas::unpack(c.pixel(x, y).unwrap());
        // The left side: 3 px of red, then the inside.
        for x in 0..3 {
            assert_eq!(px(x, 15), (255, 255, 0, 0), "left x={x}");
        }
        assert_eq!(px(3, 15).0, 0, "inside");
        // Top and right: 1 px of gray.
        assert_eq!(px(20, 0), (255, 128, 128, 128));
        assert_eq!(px(20, 1).0, 0);
        assert_eq!(px(39, 15), (255, 128, 128, 128));
        assert_eq!(px(38, 15).0, 0);
        // Bottom: 2 px of blue.
        assert_eq!(px(20, 29), (255, 0, 0, 255));
        assert_eq!(px(20, 28), (255, 0, 0, 255));
        assert_eq!(px(20, 27).0, 0);
        // The rounded corners stay clear outside the curve.
        assert_eq!(px(0, 0).0, 0);
        assert_eq!(px(39, 29).0, 0);
    }

    /// A single-color rounded border still fills as one ring.
    #[test]
    fn rounded_border_one_color() {
        let mut c = Canvas::new(20, 20).unwrap();
        let clip = IRect {
            x0: 0,
            y0: 0,
            x1: 20,
            y1: 20,
        };
        let red = Rgba::new(255, 0, 0, 255);
        rounded_border(
            &mut c,
            &Rect::new(0, 0, 20 * 64, 20 * 64),
            &[4 * 64; 8],
            &[2 * 64; 4],
            &[red; 4],
            clip,
            &mut Lines::default(),
            &mut Scratch::default(),
        );
        for (x, y) in [(10, 0), (19, 10), (10, 19), (0, 10), (1, 10)] {
            let (a, r, ..) = crate::canvas::unpack(c.pixel(x, y).unwrap());
            assert_eq!((a, r), (255, 255), "({x}, {y})");
        }
        assert_eq!(c.pixel(10, 10), Some(0));
    }

    #[test]
    fn shadow_is_outside_the_box() {
        let mut c = Canvas::new(40, 40).unwrap();
        let bx = Rect::new(10 * 64, 10 * 64, 20 * 64, 20 * 64);
        let clip = IRect {
            x0: 0,
            y0: 0,
            x1: 40,
            y1: 40,
        };
        shadow(
            &mut c,
            &bx,
            &[0; 8],
            8 * 64,
            Rgba::new(0, 0, 0, 255),
            &bx,
            &[0; 8],
            false,
            clip,
            &mut Lines::default(),
            &mut Scratch::default(),
        );
        assert_eq!(c.pixel(20, 20), Some(0), "no shadow under the box");
        let (a, ..) = crate::canvas::unpack(c.pixel(8, 20).unwrap());
        assert!(a > 0, "shadow around the box");
        assert_eq!(c.pixel(0, 0), Some(0));
    }
}
