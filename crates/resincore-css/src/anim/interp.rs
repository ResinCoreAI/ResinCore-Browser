//! Interpolation of computed values (css-animations design §4).
//!
//! Numbers, lengths, colours and transforms interpolate; every other longhand is discrete and
//! flips at `t = 0.5`. Results are rounded to the fixed-point units of [`ComputedStyle`], and
//! `t` outside `[0, 1]` (a `cubic-bezier()` that overshoots) extrapolates within each value's
//! range.

use crate::cascade::copy_prop;
use crate::computed::{ComputedStyle, LineHeight, Visibility};
use crate::generated::PropId;
use crate::transform::{ONE, Op3, Shift, Transform, sin_cos};
use crate::values::{Length, Rgba};

/// `true` if `p` interpolates (otherwise it is discrete; CSS transitions only run for these).
pub(crate) fn is_interpolable(p: PropId) -> bool {
    use PropId as P;
    matches!(
        p,
        P::Top
            | P::Right
            | P::Bottom
            | P::Left
            | P::Width
            | P::Height
            | P::MinWidth
            | P::MinHeight
            | P::MaxWidth
            | P::MaxHeight
            | P::MarginTop
            | P::MarginRight
            | P::MarginBottom
            | P::MarginLeft
            | P::PaddingTop
            | P::PaddingRight
            | P::PaddingBottom
            | P::PaddingLeft
            | P::BorderTopWidth
            | P::BorderRightWidth
            | P::BorderBottomWidth
            | P::BorderLeftWidth
            | P::BorderTopColor
            | P::BorderRightColor
            | P::BorderBottomColor
            | P::BorderLeftColor
            | P::Color
            | P::BackgroundColor
            | P::FontSize
            | P::FontWeight
            | P::LineHeight
            | P::TextIndent
            | P::Visibility
            | P::ZIndex
            | P::Opacity
            | P::TextDecorationColor
            | P::FlexGrow
            | P::FlexShrink
            | P::RowGap
            | P::ColumnGap
            | P::Transform
            | P::Translate
            | P::Rotate
            | P::Scale
            | P::BorderTopLeftRadius
            | P::BorderTopRightRadius
            | P::BorderBottomRightRadius
            | P::BorderBottomLeftRadius
            | P::LetterSpacing
    )
}

/// `true` if `a` and `b` have the same computed value of `p`.
pub(crate) fn same(a: &ComputedStyle, b: &ComputedStyle, p: PropId) -> bool {
    let mut x = a.clone();
    copy_prop(&mut x, b, p);
    x == *a
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

fn lerp_i32(a: i32, b: i32, t: f64) -> i32 {
    let v = lerp(f64::from(a), f64::from(b), t).round();
    v.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

fn lerp_i64(a: i64, b: i64, t: f64) -> i64 {
    let v = lerp(a as f64, b as f64, t).round();
    v.clamp(-9.0e18, 9.0e18) as i64
}

/// Two lengths: `None` if one is `auto` (then the value is discrete).
fn lerp_len(a: Length, b: Length, t: f64, nonneg: bool) -> Option<Length> {
    let parts = |l: Length| match l {
        Length::Px(v) => Some((v, 0, false)),
        Length::Percent(p) => Some((0, p, true)),
        Length::Calc(v, p) => Some((v, p, true)),
        Length::Auto => None,
    };
    let (ap, apc, ahas) = parts(a)?;
    let (bp, bpc, bhas) = parts(b)?;
    let clamp = |v: i32| if nonneg { v.max(0) } else { v };
    let px = lerp_i32(ap, bp, t);
    let pc = lerp_i32(apc, bpc, t);
    Some(match (ahas, bhas) {
        (false, false) => Length::Px(clamp(px)),
        _ if ap == 0 && bp == 0 => Length::Percent(clamp(pc)),
        _ => Length::Calc(px, pc),
    })
}

/// Colours in premultiplied sRGB (CSS Color 4 §12.3), result un-premultiplied.
fn lerp_color(a: Rgba, b: Rgba, t: f64) -> Rgba {
    let pre = |c: Rgba| {
        let al = f64::from(c.a) / 255.0;
        (
            f64::from(c.r) * al,
            f64::from(c.g) * al,
            f64::from(c.b) * al,
            f64::from(c.a),
        )
    };
    let (ar, ag, ab, aa) = pre(a);
    let (br, bg, bb, ba) = pre(b);
    let alpha = lerp(aa, ba, t).clamp(0.0, 255.0);
    if alpha <= 0.0 {
        return Rgba::TRANSPARENT;
    }
    let al = alpha / 255.0;
    let ch = |x: f64, y: f64| (lerp(x, y, t) / al).round().clamp(0.0, 255.0) as u8;
    Rgba {
        r: ch(ar, br),
        g: ch(ag, bg),
        b: ch(ab, bb),
        a: alpha.round() as u8,
    }
}

/// `opacity` as alpha; any value below 1.0 stays at most 254 (see [`ComputedStyle::opacity`]).
fn lerp_opacity(a: u8, b: u8, t: f64) -> u8 {
    let v = lerp(f64::from(a), f64::from(b), t).clamp(0.0, 255.0);
    if v >= 255.0 {
        255
    } else {
        v.round().min(254.0) as u8
    }
}

fn lerp_shift(a: Shift, b: Shift, t: f64) -> Shift {
    Shift {
        px: lerp_i64(a.px, b.px, t),
        w: lerp_i64(a.w, b.w, t),
        h: lerp_i64(a.h, b.h, t),
    }
}

/// Two 3D function lists of the same shape, function by function (CSS Transforms 2 §16);
/// `None` when the shapes differ.
fn lerp_ops(a: &[Op3], b: &[Op3], t: f64) -> Option<std::sync::Arc<[Op3]>> {
    if a.len() != b.len() {
        return None;
    }
    let ang = |x: i32, y: i32| {
        // The shorter way round (angles are kept in [0, 360)).
        let mut d = i64::from(y) - i64::from(x);
        if d > 180 * 64 {
            d -= 360 * 64;
        } else if d < -180 * 64 {
            d += 360 * 64;
        }
        lerp_i64(i64::from(x), i64::from(x) + d, t).rem_euclid(360 * 64) as i32
    };
    a.iter()
        .zip(b)
        .map(|(x, y)| {
            Some(match (*x, *y) {
                (Op3::Flat(p), Op3::Flat(q)) => Op3::Flat(lerp_transform(&p, &q, t)),
                (
                    Op3::Translate {
                        x: x0,
                        y: y0,
                        z: z0,
                    },
                    Op3::Translate {
                        x: x1,
                        y: y1,
                        z: z1,
                    },
                ) => Op3::Translate {
                    x: lerp_shift(x0, x1, t),
                    y: lerp_shift(y0, y1, t),
                    z: lerp_i64(z0, z1, t),
                },
                (Op3::Scale(p), Op3::Scale(q)) => {
                    Op3::Scale([0, 1, 2].map(|i| lerp_i64(p[i], q[i], t)))
                }
                (Op3::Rotate { axis: p, angle: m }, Op3::Rotate { axis: q, angle: n })
                    if p == q =>
                {
                    Op3::Rotate {
                        axis: p,
                        angle: ang(m, n),
                    }
                }
                (Op3::Perspective(Some(p)), Op3::Perspective(Some(q))) => {
                    Op3::Perspective(Some(lerp_i64(p, q, t)))
                }
                (p, q) if p == q => p,
                _ => return None,
            })
        })
        .collect::<Option<Vec<_>>>()
        .map(std::sync::Arc::from)
}

/// A 2D matrix's linear part decomposed (CSS Transforms 1 §interpolation of matrices):
/// rotation (degrees), scale x/y and the x-skew factor.
struct Decomposed {
    angle: f64,
    sx: f64,
    sy: f64,
    skew: f64,
}

fn decompose(t: &Transform) -> Option<Decomposed> {
    let [a, b, c, d] = t.linear.map(|v| v as f64 / ONE as f64);
    // Rows of the CSS "unmatrix": row0 = (a, b), row1 = (c, d).
    let (mut r0x, mut r0y) = (a, b);
    let (mut r1x, mut r1y) = (c, d);
    let mut sx = (r0x * r0x + r0y * r0y).sqrt();
    if sx == 0.0 {
        return None;
    }
    r0x /= sx;
    r0y /= sx;
    let mut skew = r0x * r1x + r0y * r1y;
    r1x -= skew * r0x;
    r1y -= skew * r0y;
    let mut sy = (r1x * r1x + r1y * r1y).sqrt();
    if sy == 0.0 {
        return None;
    }
    skew /= sy;
    // A reflection: flip x.
    if a * d - b * c < 0.0 {
        sx = -sx;
        skew = -skew;
        r0x = -r0x;
        r0y = -r0y;
    }
    let _ = (r1x, r1y);
    let angle = r0y.atan2(r0x).to_degrees();
    if !(angle.is_finite() && sx.is_finite() && sy.is_finite() && skew.is_finite()) {
        return None;
    }
    sy = sy.max(f64::MIN_POSITIVE);
    Some(Decomposed {
        angle,
        sx,
        sy,
        skew,
    })
}

fn fixed(v: f64) -> i64 {
    let m = 10_000.0 * ONE as f64;
    (v * ONE as f64).round().clamp(-m, m) as i64
}

/// Recompose `rotate(angle) · skewX · scale(sx, sy)` with the integer transform code.
fn recompose(d: &Decomposed) -> [i64; 4] {
    // Angle in 1/64 degree, rounded: the same matrix on every platform.
    let a = (d.angle * 64.0).round().clamp(-1.0e9, 1.0e9) as i32;
    let (s, c) = sin_cos(a);
    let rot = [c, s, -s, c];
    let skew = [ONE, 0, fixed(d.skew), ONE];
    let scale = [fixed(d.sx), 0, 0, fixed(d.sy)];
    let mul = |m: [i64; 4], n: [i64; 4]| {
        let f = |x: i64, y: i64, z: i64, w: i64| {
            ((i128::from(x) * i128::from(y) + i128::from(z) * i128::from(w)) / i128::from(ONE))
                .clamp(-(10_000 * i128::from(ONE)), 10_000 * i128::from(ONE)) as i64
        };
        [
            f(m[0], n[0], m[2], n[1]),
            f(m[1], n[0], m[3], n[1]),
            f(m[0], n[2], m[2], n[3]),
            f(m[1], n[2], m[3], n[3]),
        ]
    };
    mul(mul(rot, skew), scale)
}

/// Two transforms: translations linearly; the linear parts by decomposition (rotation keeps
/// its length through the middle), or component-wise when one is degenerate (`scale(0)`).
pub(crate) fn lerp_transform(a: &Transform, b: &Transform, t: f64) -> Transform {
    if a == b {
        return *a;
    }
    let tx = lerp_shift(a.tx, b.tx, t);
    let ty = lerp_shift(a.ty, b.ty, t);
    let linear = match (decompose(a), decompose(b)) {
        _ if a.linear == b.linear => a.linear,
        (Some(da), Some(db)) => {
            let mut aa = da.angle;
            let mut ba = db.angle;
            // A flip on one side only: interpolate the flip as a rotation (Transforms 1).
            let (mut asx, mut asy) = (da.sx, da.sy);
            let (bsx, bsy) = (db.sx, db.sy);
            if (asx < 0.0 && bsy < 0.0) || (asy < 0.0 && bsx < 0.0) {
                asx = -asx;
                asy = -asy;
                aa += if aa < 0.0 { 180.0 } else { -180.0 };
            }
            if aa == 0.0 {
                aa = 360.0;
            }
            if ba == 0.0 {
                ba = 360.0;
            }
            if (aa - ba).abs() > 180.0 {
                if aa > ba {
                    aa -= 360.0;
                } else {
                    ba -= 360.0;
                }
            }
            recompose(&Decomposed {
                angle: lerp(aa, ba, t),
                sx: lerp(asx, bsx, t),
                sy: lerp(asy, bsy, t),
                skew: lerp(da.skew, db.skew, t),
            })
        }
        _ => std::array::from_fn(|i| {
            lerp_i64(a.linear[i], b.linear[i], t).clamp(-10_000 * ONE, 10_000 * ONE)
        }),
    };
    Transform { linear, tx, ty }
}

/// Set `dst`'s value of `p` to the interpolation from `a` (t = 0) to `b` (t = 1).
pub(crate) fn interpolate(
    dst: &mut ComputedStyle,
    a: &ComputedStyle,
    b: &ComputedStyle,
    p: PropId,
    t: f64,
) {
    use PropId as P;
    if !t.is_finite() {
        return copy_prop(dst, a, p);
    }
    if t == 0.0 {
        return copy_prop(dst, a, p);
    }
    if t == 1.0 {
        return copy_prop(dst, b, p);
    }
    let discrete = |dst: &mut ComputedStyle| copy_prop(dst, if t < 0.5 { a } else { b }, p);
    macro_rules! len {
        ($($f:ident).+, $nonneg:expr) => {
            match lerp_len(a.$($f).+, b.$($f).+, t, $nonneg) {
                Some(v) => dst.$($f).+ = v,
                None => discrete(dst),
            }
        };
    }
    macro_rules! color {
        ($($f:ident).+) => {
            dst.$($f).+ = lerp_color(a.$($f).+, b.$($f).+, t)
        };
    }
    macro_rules! int {
        ($($f:ident).+, $lo:expr) => {
            dst.$($f).+ = lerp_i32(a.$($f).+, b.$($f).+, t).max($lo)
        };
    }
    match p {
        P::Top => len!(inset.top, false),
        P::Right => len!(inset.right, false),
        P::Bottom => len!(inset.bottom, false),
        P::Left => len!(inset.left, false),
        // A size keyword (`min-content`, ...) computes to `auto`: discrete.
        P::Width => len!(width, true),
        P::Height => len!(height, true),
        P::MinWidth => len!(min_width, true),
        P::MinHeight => len!(min_height, true),
        P::MaxWidth => len!(max_width, true),
        P::MaxHeight => len!(max_height, true),
        P::MarginTop => len!(margin.top, false),
        P::MarginRight => len!(margin.right, false),
        P::MarginBottom => len!(margin.bottom, false),
        P::MarginLeft => len!(margin.left, false),
        P::PaddingTop => len!(padding.top, true),
        P::PaddingRight => len!(padding.right, true),
        P::PaddingBottom => len!(padding.bottom, true),
        P::PaddingLeft => len!(padding.left, true),
        P::BorderTopWidth => int!(border_width.top, 0),
        P::BorderRightWidth => int!(border_width.right, 0),
        P::BorderBottomWidth => int!(border_width.bottom, 0),
        P::BorderLeftWidth => int!(border_width.left, 0),
        P::BorderTopColor => color!(border_color.top),
        P::BorderRightColor => color!(border_color.right),
        P::BorderBottomColor => color!(border_color.bottom),
        P::BorderLeftColor => color!(border_color.left),
        P::Color => color!(color),
        P::BackgroundColor => color!(background_color),
        P::TextDecorationColor => color!(text_decoration_color),
        P::FontSize => int!(font_size, 0),
        P::FontWeight => {
            let w = lerp(f64::from(a.font_weight), f64::from(b.font_weight), t);
            dst.font_weight = w.round().clamp(1.0, 1000.0) as u16;
        }
        P::LineHeight => match (a.line_height, b.line_height) {
            (LineHeight::Px(x), LineHeight::Px(y)) => {
                dst.line_height = LineHeight::Px(lerp_i32(x, y, t).max(0))
            }
            (LineHeight::Number(x), LineHeight::Number(y)) => {
                dst.line_height = LineHeight::Number(lerp_i32(x, y, t).max(0))
            }
            _ => discrete(dst),
        },
        P::TextIndent => len!(text_indent, false),
        P::LetterSpacing => int!(letter_spacing, i32::MIN),
        P::Visibility => {
            // Visible for the whole interval if either end is (CSS Transitions 1 §6).
            dst.visibility = if t <= 0.0 {
                a.visibility
            } else if t >= 1.0 {
                b.visibility
            } else if a.visibility == Visibility::Visible || b.visibility == Visibility::Visible {
                Visibility::Visible
            } else {
                b.visibility
            };
        }
        P::ZIndex => match (a.z_index, b.z_index) {
            (Some(x), Some(y)) => dst.z_index = Some(lerp_i32(x, y, t)),
            _ => discrete(dst),
        },
        P::Opacity => dst.opacity = lerp_opacity(a.opacity, b.opacity, t),
        P::FlexGrow => int!(flex_grow, 0),
        P::FlexShrink => int!(flex_shrink, 0),
        P::RowGap => len!(row_gap, true),
        P::ColumnGap => len!(column_gap, true),
        P::Transform | P::Translate | P::Rotate | P::Scale => {
            let i = match p {
                P::Translate => 1,
                P::Rotate => 2,
                P::Scale => 3,
                _ => 0,
            };
            dst.transforms[i] = lerp_transform(&a.transforms[i], &b.transforms[i], t);
            dst.transforms_3d[i] = match (&a.transforms_3d[i], &b.transforms_3d[i]) {
                (None, None) => None,
                (Some(x), Some(y)) => match lerp_ops(x, y, t) {
                    Some(v) => Some(v),
                    None => (if t < 0.5 { x } else { y }).clone().into(),
                },
                // One end is flat: the 3D functions switch at the midpoint.
                (x, y) => (if t < 0.5 { x } else { y }).clone(),
            };
        }
        P::BorderTopLeftRadius
        | P::BorderTopRightRadius
        | P::BorderBottomRightRadius
        | P::BorderBottomLeftRadius => {
            let i = match p {
                P::BorderTopLeftRadius => 0,
                P::BorderTopRightRadius => 1,
                P::BorderBottomRightRadius => 2,
                _ => 3,
            };
            let (x, y) = (a.border_radius[i], b.border_radius[i]);
            match (lerp_len(x[0], y[0], t, true), lerp_len(x[1], y[1], t, true)) {
                (Some(h), Some(v)) => dst.border_radius[i] = [h, v],
                _ => discrete(dst),
            }
        }
        _ => discrete(dst),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::values::PX;

    #[test]
    fn numbers_lengths_colors() {
        let mut a = ComputedStyle::initial();
        let mut b = ComputedStyle::initial();
        a.opacity = 0;
        b.opacity = 255;
        a.width = Length::Px(0);
        b.width = Length::Px(100 * PX);
        a.background_color = Rgba::new(255, 0, 0, 255);
        b.background_color = Rgba::new(0, 0, 255, 255);
        let mut d = a.clone();
        for p in [PropId::Opacity, PropId::Width, PropId::BackgroundColor] {
            interpolate(&mut d, &a, &b, p, 0.5);
        }
        assert_eq!(d.opacity, 128);
        assert_eq!(d.width, Length::Px(50 * PX));
        assert_eq!(d.background_color, Rgba::new(128, 0, 128, 255));
        // Opacity just below 1 still makes a stacking context.
        interpolate(&mut d, &a, &b, PropId::Opacity, 0.999);
        assert_eq!(d.opacity, 254);
        // Overshoot clamps to the value range.
        interpolate(&mut d, &a, &b, PropId::Width, -0.5);
        assert_eq!(d.width, Length::Px(0));
        // Px and % mix into calc().
        b.width = Length::Percent(100 * PX);
        a.width = Length::Px(64 * PX);
        interpolate(&mut d, &a, &b, PropId::Width, 0.5);
        assert_eq!(d.width, Length::Calc(32 * PX, 50 * PX));
        // auto is discrete.
        a.width = Length::Auto;
        interpolate(&mut d, &a, &b, PropId::Width, 0.4);
        assert_eq!(d.width, Length::Auto);
        interpolate(&mut d, &a, &b, PropId::Width, 0.6);
        assert_eq!(d.width, b.width);
        // Transparent to a colour does not go through grey.
        a.background_color = Rgba::TRANSPARENT;
        b.background_color = Rgba::new(0, 0, 255, 255);
        interpolate(&mut d, &a, &b, PropId::BackgroundColor, 0.5);
        assert_eq!(d.background_color, Rgba::new(0, 0, 255, 128));
    }

    #[test]
    fn transforms_keep_rotation_and_translation() {
        let tr = |x: i64| Transform {
            tx: Shift { px: x, w: 0, h: 0 },
            ..Transform::IDENTITY
        };
        let m = lerp_transform(&tr(0), &tr(6400), 0.25);
        assert_eq!(m.tx.px, 1600);
        assert!(m.linear == Transform::IDENTITY.linear);
        // rotate(0) → rotate(180deg) is a half turn at the middle, never degenerate.
        let (s, c) = sin_cos(180 * 64);
        let half = Transform {
            linear: [c, s, -s, c],
            ..Transform::IDENTITY
        };
        for i in 1..10 {
            let m = lerp_transform(&Transform::IDENTITY, &half, f64::from(i) / 10.0);
            assert!(!m.is_degenerate(), "{i}");
        }
        let mid = lerp_transform(&Transform::IDENTITY, &half, 0.5);
        let (s90, c90) = sin_cos(90 * 64);
        assert!((mid.linear[0] - c90).abs() < 64 && (mid.linear[1].abs() - s90).abs() < 64);
        // scale(0) → scale(1) goes through scale(0.5).
        let zero = Transform {
            linear: [0, 0, 0, 0],
            ..Transform::IDENTITY
        };
        let m = lerp_transform(&zero, &Transform::IDENTITY, 0.5);
        assert_eq!(m.linear, [ONE / 2, 0, 0, ONE / 2]);
    }

    #[test]
    fn discrete_flips_at_half() {
        let a = ComputedStyle::initial();
        let mut b = ComputedStyle::initial();
        b.display = crate::computed::Display::Block;
        let mut d = a.clone();
        interpolate(&mut d, &a, &b, PropId::Display, 0.49);
        assert_eq!(d.display, a.display);
        interpolate(&mut d, &a, &b, PropId::Display, 0.5);
        assert_eq!(d.display, b.display);
        assert!(!is_interpolable(PropId::Display));
        assert!(same(&a, &a, PropId::Display));
        assert!(!same(&a, &b, PropId::Display));
    }
}
