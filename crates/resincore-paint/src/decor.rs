//! Box decorations to display items (modern-css design §5): corner radii, gradient geometry
//! (CSS Images 3 §3) and box shadows (CSS Backgrounds 3 §7).
//!
//! Integer arithmetic only, like the rasterizer: angles go through the sine table of
//! [`resincore_css::transform::sin_cos`] and lengths through an integer square root, so the
//! items are the same on every platform.

use resincore_css::Length;
use resincore_css::decor::{BoxDecor, ColorStop, Gradient, LinearDir, RadialSize, Shadow};
use resincore_css::transform::sin_cos;

use crate::list::{GradientPaint, Item, MAX_GRADIENT_STOPS};
use crate::types::{Rect, Rgba};

fn isqrt(v: i128) -> i64 {
    if v <= 0 {
        return 0;
    }
    let mut x = (v as f64).sqrt() as i128;
    while x * x > v {
        x -= 1;
    }
    while (x + 1) * (x + 1) <= v {
        x += 1;
    }
    x.min(i128::from(i64::MAX)) as i64
}

fn clamp32(v: i64) -> i32 {
    v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// Largest magnitude of a resolved length (1/64 px): far beyond any page, small enough that
/// the products below stay inside `i64`.
const MAX_LEN: i64 = 1 << 40;

/// `l` resolved against `base` (1/64 px), bounded by [`MAX_LEN`].
fn resolve(l: Length, base: i64) -> i64 {
    let pct = |p: i32| i128::from(base) * i128::from(p) / 6400;
    let v = match l {
        Length::Px(v) => i128::from(v),
        Length::Percent(p) => pct(p),
        Length::Calc(v, p) => i128::from(v) + pct(p),
        Length::Auto => 0,
    };
    v.clamp(-i128::from(MAX_LEN), i128::from(MAX_LEN)) as i64
}

/// Used corner radii of a `w` x `h` box: `[tl.x, tl.y, tr.x, tr.y, br.x, br.y, bl.x, bl.y]`.
pub(crate) fn radii(d: &BoxDecor, w: i32, h: i32) -> [i32; 8] {
    let mut out = [0i32; 8];
    for (i, [rx, ry]) in d.radii.iter().enumerate() {
        out[2 * i] = clamp32(resolve(*rx, i64::from(w)).max(0));
        out[2 * i + 1] = clamp32(resolve(*ry, i64::from(h)).max(0));
    }
    out
}

/// Radii of a shape grown by `by` (negative: shrunk); a zero radius stays zero.
pub(crate) fn grow_radii(r: &[i32; 8], by: i32) -> [i32; 8] {
    r.map(|v| {
        if v > 0 {
            v.saturating_add(by).max(0)
        } else {
            0
        }
    })
}

/// `r` grown by `by` on every side.
pub(crate) fn grow(r: &Rect, by: i32) -> Rect {
    Rect {
        x: r.x.saturating_sub(by),
        y: r.y.saturating_sub(by),
        width: r.width.saturating_add(by.saturating_mul(2)).max(0),
        height: r.height.saturating_add(by.saturating_mul(2)).max(0),
    }
}

/// Stop positions (1/65536 of `len`) after the fixup of CSS Images 3 §3.4.3.
fn stops(list: &[ColorStop], len: i64) -> Vec<(i32, Rgba)> {
    let n = list.len().min(MAX_GRADIENT_STOPS);
    let list = &list[..n];
    let len = len.max(1);
    let mut pos: Vec<Option<i64>> = list
        .iter()
        .map(|s| s.pos.map(|p| resolve(p, len).saturating_mul(65536) / len))
        .collect();
    if let Some(first) = pos.first_mut() {
        first.get_or_insert(0);
    }
    if let Some(last) = pos.last_mut() {
        last.get_or_insert(65536);
    }
    let mut max = i64::MIN;
    for p in pos.iter_mut().flatten() {
        max = max.max(*p);
        *p = max;
    }
    let mut i = 0;
    while i < pos.len() {
        if pos[i].is_some() {
            i += 1;
            continue;
        }
        let a = i - 1;
        let mut b = i;
        while b < pos.len() && pos[b].is_none() {
            b += 1;
        }
        let (pa, pb) = (
            pos[a].unwrap_or(0),
            pos.get(b).copied().flatten().unwrap_or(65536),
        );
        let gaps = (b - a) as i64;
        for (k, p) in pos.iter_mut().enumerate().take(b).skip(i) {
            *p = Some(pa + (pb - pa) * (k - a) as i64 / gaps);
        }
        i = b;
    }
    list.iter()
        .zip(pos)
        .map(|(s, p)| {
            let c = s.color;
            (clamp32(p.unwrap_or(0)), Rgba::new(c.r, c.g, c.b, c.a))
        })
        .collect()
}

/// Geometry and stops of gradient `g` over a `w` x `h` positioning area at offset `(ox, oy)`
/// from the item's rectangle.
pub(crate) fn gradient(g: &Gradient, w: i32, h: i32, ox: i32, oy: i32) -> Option<GradientPaint> {
    let (w64, h64) = (i64::from(w.max(0)), i64::from(h.max(0)));
    let (ox, oy) = (i64::from(ox), i64::from(oy));
    match g {
        // Drawn as images (`build::Builder::paint_background_image`).
        Gradient::Image(_) => None,
        Gradient::Linear {
            dir,
            stops: list,
            repeating,
            ..
        } => {
            // Direction vector (any length) and the gradient line length.
            let (dx, dy) = match *dir {
                LinearDir::Angle(a) => {
                    let (s, c) = sin_cos(a);
                    (s, -c)
                }
                LinearDir::Corner { right, bottom } => {
                    let sx = if right { 1 } else { -1 };
                    let sy = if bottom { 1 } else { -1 };
                    (sx * h64, sy * w64)
                }
            };
            let norm = isqrt(i128::from(dx) * i128::from(dx) + i128::from(dy) * i128::from(dy));
            if norm == 0 {
                return None;
            }
            let len = (i128::from(w64) * i128::from(dx.abs())
                + i128::from(h64) * i128::from(dy.abs()))
                / i128::from(norm);
            let len = len.clamp(0, i128::from(i32::MAX)) as i64;
            let hx = (i128::from(dx) * i128::from(len) / 2 / i128::from(norm)) as i64;
            let hy = (i128::from(dy) * i128::from(len) / 2 / i128::from(norm)) as i64;
            let (cx, cy) = (ox + w64 / 2, oy + h64 / 2);
            Some(GradientPaint {
                radial: false,
                geom: [
                    clamp32(cx - hx),
                    clamp32(cy - hy),
                    clamp32(cx + hx),
                    clamp32(cy + hy),
                ],
                repeating: *repeating,
                stops: stops(list, len),
                tile: [0; 4],
            })
        }
        Gradient::Radial {
            circle,
            size,
            at,
            stops: list,
            repeating,
            ..
        } => {
            let cx = resolve(at[0], w64);
            let cy = resolve(at[1], h64);
            let (near_x, far_x) = (
                cx.abs().min((w64 - cx).abs()),
                cx.abs().max((w64 - cx).abs()),
            );
            let (near_y, far_y) = (
                cy.abs().min((h64 - cy).abs()),
                cy.abs().max((h64 - cy).abs()),
            );
            // √2 in 1/65536.
            let root2 = |v: i64| v.saturating_mul(92682) / 65536;
            let (rx, ry) = match (size, circle) {
                (RadialSize::ClosestSide, true) => {
                    let r = near_x.min(near_y);
                    (r, r)
                }
                (RadialSize::FarthestSide, true) => {
                    let r = far_x.max(far_y);
                    (r, r)
                }
                (RadialSize::ClosestCorner, true) => {
                    let r = isqrt(i128::from(near_x).pow(2) + i128::from(near_y).pow(2));
                    (r, r)
                }
                (RadialSize::FarthestCorner, true) => {
                    let r = isqrt(i128::from(far_x).pow(2) + i128::from(far_y).pow(2));
                    (r, r)
                }
                (RadialSize::ClosestSide, false) => (near_x, near_y),
                (RadialSize::FarthestSide, false) => (far_x, far_y),
                (RadialSize::ClosestCorner, false) => (root2(near_x), root2(near_y)),
                (RadialSize::FarthestCorner, false) => (root2(far_x), root2(far_y)),
                (RadialSize::Radii(a, b), _) => (resolve(*a, w64), resolve(*b, h64)),
            };
            let (rx, ry) = (rx.max(1), ry.max(1));
            Some(GradientPaint {
                radial: true,
                geom: [clamp32(ox + cx), clamp32(oy + cy), clamp32(rx), clamp32(ry)],
                repeating: *repeating,
                stops: stops(list, rx),
                tile: [0; 4],
            })
        }
    }
}

/// The shadow item of `s` for a box with border box `bb`, radii `r` and padding box `pb`
/// (radii `pr`).
pub(crate) fn shadow(s: &Shadow, bb: &Rect, r: &[i32; 8], pb: &Rect, pr: &[i32; 8]) -> Item {
    let c = s.color;
    let color = Rgba::new(c.r, c.g, c.b, c.a);
    let mv = |x: &Rect| Rect {
        x: x.x.saturating_add(s.offset[0]),
        y: x.y.saturating_add(s.offset[1]),
        ..*x
    };
    if s.inset {
        Item::Shadow {
            // `saturating_neg`: a spread of `i32::MIN` has no `i32` negation.
            shape: grow(&mv(pb), s.spread.saturating_neg()),
            radii: grow_radii(pr, s.spread.saturating_neg()),
            blur: s.blur.max(0),
            color,
            border_box: *pb,
            box_radii: *pr,
            inset: true,
        }
    } else {
        Item::Shadow {
            shape: grow(&mv(bb), s.spread),
            radii: grow_radii(r, s.spread),
            blur: s.blur.max(0),
            color,
            border_box: *bb,
            box_radii: *r,
            inset: false,
        }
    }
}

/// Most tiles one background layer draws.
pub(crate) const MAX_TILES: usize = 4096;

/// `l` resolved against `basis` (1/64 px); `None` for `auto`.
fn resolve_auto(l: Length, basis: i64) -> Option<i64> {
    match l {
        Length::Auto => None,
        _ => Some(resolve(l, basis)),
    }
}

/// Where the tiles of background image `bg` (natural size `natural` in CSS px) go: their
/// destination rectangles (1/64 px), covering the painting area `area` from the positioning
/// area `pad`. Empty when nothing is drawn or more than [`MAX_TILES`] tiles would be needed
/// (then only the anchored tile is drawn).
pub(crate) fn background_tiles(
    bg: &resincore_css::decor::BgImage,
    natural: (u32, u32),
    pad: &Rect,
    area: &Rect,
) -> Vec<Rect> {
    use resincore_css::decor::{BgSize, Repeat};
    let place = &bg.place;
    let (nw, nh) = (i64::from(natural.0) * 64, i64::from(natural.1) * 64);
    if nw <= 0 || nh <= 0 {
        return Vec::new();
    }
    let (pw, ph) = (i64::from(pad.width.max(0)), i64::from(pad.height.max(0)));
    let res = resolve_auto;
    let (tw, th) = match place.size {
        BgSize::Cover | BgSize::Contain => {
            if pw == 0 || ph == 0 {
                return Vec::new();
            }
            // Compare pw/nw with ph/nh without division.
            let width_led = (pw * nh >= ph * nw) == matches!(place.size, BgSize::Cover);
            if width_led {
                (pw, nh * pw / nw)
            } else {
                (nw * ph / nh, ph)
            }
        }
        BgSize::Explicit(w, h) => match (res(w, pw), res(h, ph)) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, nh * w / nw),
            (None, Some(h)) => (nw * h / nh, h),
            (None, None) => (nw, nh),
        },
    };
    if tw <= 0 || th <= 0 {
        return Vec::new();
    }
    let x0 = i64::from(pad.x) + res(place.position[0], pw - tw).unwrap_or(0);
    let y0 = i64::from(pad.y) + res(place.position[1], ph - th).unwrap_or(0);
    let axis = |start: i64, tile: i64, lo: i64, hi: i64, rep: Repeat| -> Vec<i64> {
        match rep {
            Repeat::NoRepeat => vec![start],
            Repeat::Repeat => {
                // The first tile at or before `lo` (`start - k * tile` is in `[lo, lo + tile)`).
                let mut first = start - (start - lo).div_euclid(tile) * tile;
                if first > lo {
                    first -= tile;
                }
                let n = ((hi - first) + tile - 1) / tile;
                if n <= 0 || n as usize > MAX_TILES {
                    return vec![start];
                }
                (0..n).map(|i| first + i * tile).collect()
            }
        }
    };
    let (ax0, ay0) = (i64::from(area.x), i64::from(area.y));
    let (ax1, ay1) = (ax0 + i64::from(area.width), ay0 + i64::from(area.height));
    let xs = axis(x0, tw, ax0, ax1, place.repeat[0]);
    let ys = axis(y0, th, ay0, ay1, place.repeat[1]);
    if xs.len().saturating_mul(ys.len()) > MAX_TILES {
        return Vec::new();
    }
    let c = |v: i64| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    let mut out = Vec::new();
    for &y in &ys {
        for &x in &xs {
            if x + tw > ax0 && x < ax1 && y + th > ay0 && y < ay1 {
                out.push(Rect::new(c(x), c(y), c(tw), c(th)));
            }
        }
    }
    out
}

/// Most solid bands one gradient layer becomes before it is drawn as one tiled gradient.
const MAX_BANDS: usize = 16384;

/// `v` (1/64 px) rounded to a whole pixel.
fn round_px(v: i64) -> i64 {
    (v + 32).div_euclid(64) * 64
}

/// The items of gradient layer `g` (a linear or radial gradient), positioned in `origin`
/// (the `background-origin` box) and painted in `clip` (the `background-clip` box, corner
/// radii `radii`), all 1/64 px; pushed onto `out`.
///
/// A gradient has no natural size: an `auto` size is the positioning area's. A tile that
/// repeats along an axis is sized and placed in whole pixels along it, so the tiles do not
/// drift and a hard 1px stop covers exactly one pixel, as in Chrome.
///
/// A linear gradient along an axis whose tile is only solid bands (`linear-gradient(red 1px,
/// transparent 1px)`, the lines of a grid) becomes one rectangle fill per band and tile row
/// or column, each spanning the whole area across the gradient; anything else is one
/// [`Item::Gradient`] whose rasterization wraps every pixel into the anchored tile.
pub(crate) fn gradient_layer(
    g: &Gradient,
    origin: &Rect,
    clip: &Rect,
    radii: &[i32; 8],
    out: &mut Vec<Item>,
) {
    use resincore_css::decor::{BgSize, Repeat};
    let place = g.place();
    let (ow, oh) = (
        i64::from(origin.width.max(0)),
        i64::from(origin.height.max(0)),
    );
    let (mut tw, mut th) = match place.size {
        BgSize::Cover | BgSize::Contain => (ow, oh),
        BgSize::Explicit(w, h) => (
            resolve_auto(w, ow).unwrap_or(ow),
            resolve_auto(h, oh).unwrap_or(oh),
        ),
    };
    if tw <= 0 || th <= 0 || clip.is_empty() {
        return;
    }
    let (cx0, cy0) = (i64::from(clip.x), i64::from(clip.y));
    let (cx1, cy1) = (cx0 + i64::from(clip.width), cy0 + i64::from(clip.height));
    let rep = place.repeat.map(|r| r == Repeat::Repeat);
    let mut x0 = i64::from(origin.x) + resolve(place.position[0], ow - tw);
    let mut y0 = i64::from(origin.y) + resolve(place.position[1], oh - th);
    // Tiles that actually repeat inside the painting area: whole pixels.
    let repeats_x = rep[0] && (x0 > cx0 || x0 + tw < cx1);
    let repeats_y = rep[1] && (y0 > cy0 || y0 + th < cy1);
    if repeats_x {
        tw = round_px(tw).max(64);
        x0 = round_px(x0);
    }
    if repeats_y {
        th = round_px(th).max(64);
        y0 = round_px(y0);
    }
    // The painting area: the clip box, only the anchored tile along an axis that does not
    // repeat.
    let (mut ax0, mut ay0, mut ax1, mut ay1) = (cx0, cy0, cx1, cy1);
    if !rep[0] {
        ax0 = ax0.max(x0);
        ax1 = ax1.min(x0 + tw);
    }
    if !rep[1] {
        ay0 = ay0.max(y0);
        ay1 = ay1.min(y0 + th);
    }
    if ax0 >= ax1 || ay0 >= ay1 {
        return;
    }
    let whole = (ax0, ay0, ax1, ay1) == (cx0, cy0, cx1, cy1);
    let radii = if whole { *radii } else { [0; 8] };
    let area = Rect::from_edges(ax0, ay0, ax1, ay1);
    let (tw32, th32) = (clamp32(tw), clamp32(th));
    let Some(mut paint) = gradient(g, tw32, th32, 0, 0) else {
        return;
    };
    if radii.iter().all(|&r| r == 0) && solid_bands(&paint, (x0, y0, tw, th), &area, out) {
        return;
    }
    let (ox, oy) = (x0 - i64::from(area.x), y0 - i64::from(area.y));
    let (ox, oy) = (clamp32(ox), clamp32(oy));
    let [a, b, c, d] = paint.geom;
    paint.geom = if paint.radial {
        [a.saturating_add(ox), b.saturating_add(oy), c, d]
    } else {
        [
            a.saturating_add(ox),
            b.saturating_add(oy),
            c.saturating_add(ox),
            d.saturating_add(oy),
        ]
    };
    paint.tile = [
        ox,
        oy,
        if repeats_x { tw32 } else { 0 },
        if repeats_y { th32 } else { 0 },
    ];
    out.push(Item::Gradient {
        rect: area,
        radii,
        gradient: Box::new(paint),
    });
}

/// The fills of linear gradient `p` (geometry of one `tile` = x, y, width, height) over
/// `area` when it runs along an axis and is made of solid bands only; `false` (nothing
/// pushed) otherwise.
fn solid_bands(
    p: &GradientPaint,
    tile: (i64, i64, i64, i64),
    area: &Rect,
    out: &mut Vec<Item>,
) -> bool {
    let (x0, y0, tw, th) = tile;
    if p.radial || p.repeating || p.stops.is_empty() {
        return false;
    }
    let [sx, sy, ex, ey] = p.geom.map(i64::from);
    // Along x (the color depends on x only) or y.
    let (along_x, start, end, t0, len) = if sy == ey && sx != ex {
        (true, sx, ex, x0, tw)
    } else if sx == ex && sy != ey {
        (false, sy, ey, y0, th)
    } else {
        return false;
    };
    // Solid runs [a, b) in 1/65536 of the line, with their color.
    let mut runs: Vec<(i64, i64, Rgba)> = Vec::new();
    let stops = &p.stops;
    let first = stops[0];
    let last = stops[stops.len() - 1];
    runs.push((i64::MIN / 4, i64::from(first.0), first.1));
    for w in stops.windows(2) {
        let ((pa, ca), (pb, cb)) = (w[0], w[1]);
        if pb <= pa {
            continue;
        }
        if ca != cb && !(ca.a == 0 && cb.a == 0) {
            return false;
        }
        runs.push((i64::from(pa), i64::from(pb), ca));
    }
    runs.push((i64::from(last.0), i64::MAX / 4, last.1));
    // Into tile coordinates (1/64 px from the tile's start), clipped to the tile.
    let span = end - start;
    let at = |t: i64| -> i64 {
        let t = t.clamp(-(1 << 40), 1 << 40);
        (start + (i128::from(t) * i128::from(span) / 65536) as i64).clamp(0, len)
    };
    let mut bands: Vec<(i64, i64, Rgba)> = Vec::new();
    for (a, b, c) in runs {
        if c.a == 0 {
            continue;
        }
        let (pa, pb) = (at(a), at(b));
        let (lo, hi) = (pa.min(pb), pa.max(pb));
        if lo >= hi {
            continue;
        }
        // Whole pixels unless that loses the band (a hairline stays antialiased).
        let (rl, rh) = (round_px(lo), round_px(hi));
        bands.push(if rl < rh { (rl, rh, c) } else { (lo, hi, c) });
    }
    let (lo, hi) = if along_x {
        (i64::from(area.x), i64::from(area.x) + i64::from(area.width))
    } else {
        (
            i64::from(area.y),
            i64::from(area.y) + i64::from(area.height),
        )
    };
    // Tiles along the axis that touch the area (the area already is the anchored tile when
    // the layer does not repeat along it).
    let first_tile = t0 + (lo - t0).div_euclid(len) * len;
    let n = (hi - first_tile + len - 1) / len;
    if n <= 0 || (n as usize).saturating_mul(bands.len()) > MAX_BANDS {
        return n <= 0;
    }
    for k in 0..n {
        let s = first_tile + k * len;
        for &(a, b, c) in &bands {
            let (a, b) = ((s + a).max(lo), (s + b).min(hi));
            if a >= b {
                continue;
            }
            let rect = if along_x {
                Rect::from_edges(
                    a,
                    i64::from(area.y),
                    b,
                    i64::from(area.y) + i64::from(area.height),
                )
            } else {
                Rect::from_edges(
                    i64::from(area.x),
                    a,
                    i64::from(area.x) + i64::from(area.width),
                    b,
                )
            };
            out.push(Item::FillRect { rect, color: c });
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn huge_radial_center_does_not_overflow() {
        let stop = ColorStop {
            color: resincore_css::Rgba::new(0, 0, 0, 255),
            pos: Some(Length::Percent(i32::MAX)),
        };
        let g = Gradient::Radial {
            circle: false,
            size: RadialSize::FarthestCorner,
            at: [Length::Percent(i32::MAX), Length::Calc(i32::MIN, i32::MIN)],
            stops: vec![stop; 2].into(),
            repeating: true,
            place: Default::default(),
        };
        assert!(gradient(&g, i32::MAX, i32::MAX, i32::MIN, i32::MAX).is_some());
        let d = BoxDecor {
            images: vec![Some(g)].into(),
            color_clip: resincore_css::decor::BgBox::Border,
            shadows: Vec::new().into(),
            radii: [[Length::Percent(i32::MAX), Length::Calc(i32::MAX, i32::MAX)]; 4],
            space: None,
        };
        assert!(radii(&d, i32::MAX, i32::MAX).iter().all(|&r| r >= 0));
    }

    #[test]
    fn extreme_shadow_spread_does_not_overflow() {
        let r = Rect {
            x: 0,
            y: 0,
            width: 640,
            height: 640,
        };
        for inset in [true, false] {
            for spread in [i32::MIN, i32::MAX] {
                let s = Shadow {
                    offset: [i32::MIN, i32::MAX],
                    blur: i32::MIN,
                    spread,
                    color: resincore_css::Rgba::new(0, 0, 0, 255),
                    inset,
                };
                let Item::Shadow { shape, radii, .. } = shadow(&s, &r, &[64; 8], &r, &[64; 8])
                else {
                    panic!("not a shadow");
                };
                assert!(shape.width >= 0 && shape.height >= 0);
                assert!(radii.iter().all(|&v| v >= 0));
            }
        }
    }

    #[test]
    fn sine_table() {
        assert_eq!(sin_cos(0), (0, 65536));
        assert_eq!(sin_cos(90 * 64), (65536, 0));
        assert_eq!(sin_cos(180 * 64), (0, -65536));
        let (s, c) = sin_cos(45 * 64);
        assert!((s - 46341).abs() <= 1 && (c - 46341).abs() <= 1);
    }

    #[test]
    fn to_bottom_spans_the_height() {
        let g = Gradient::Linear {
            dir: LinearDir::Angle(180 * 64),
            stops: vec![
                ColorStop {
                    color: resincore_css::Rgba::new(0, 0, 0, 255),
                    pos: None,
                };
                3
            ]
            .into(),
            repeating: false,
            place: Default::default(),
        };
        let p = gradient(&g, 6400, 3200, 0, 0).unwrap();
        assert_eq!(p.geom, [3200, 0, 3200, 3200]);
        assert_eq!(
            p.stops.iter().map(|s| s.0).collect::<Vec<_>>(),
            vec![0, 32768, 65536]
        );
    }
}
