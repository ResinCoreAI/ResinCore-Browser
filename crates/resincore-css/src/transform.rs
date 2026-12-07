//! 2D transforms (modern-css design §7): `transform`, `translate`, `rotate` and `scale`.
//!
//! Values are kept in the sheet as items ([`crate::sheet::Value::Tokens`]) and composed when
//! computed into one affine [`Transform`], in integer arithmetic so every platform gets the
//! same matrix: angles go through a sine table at whole degrees (linear in between).
//!
//! 3D functions keep their 2D part: `translate3d`, `scale3d` and `matrix3d` drop z,
//! `translateZ`, `scaleZ` and `perspective` are the identity, and so are `rotateX`,
//! `rotateY` and `rotate3d` about any axis but z.

use crate::decor::LenFn;
use crate::syntax::{BlockKind, Item, Token, next_sibling};
use crate::values::Length;

/// One in the fixed-point linear part (1/65536).
pub const ONE: i64 = 65536;
/// Largest scale factor kept (in either direction), as a multiple of [`ONE`].
const MAX_FACTOR: i64 = 10_000;
/// Most transform functions in one list.
pub const MAX_FUNCTIONS: usize = 64;
/// Largest translation kept (1/64 px, or 1/64 % of the border box).
const MAX_SHIFT: i64 = 1 << 30;

/// `sin(d°)` for `d = 0..=90`, in 1/65536.
const SIN: [i64; 91] = [
    0, 1144, 2287, 3430, 4572, 5712, 6850, 7987, 9121, 10252, 11380, 12505, 13626, 14742, 15855,
    16962, 18064, 19161, 20252, 21336, 22415, 23486, 24550, 25607, 26656, 27697, 28729, 29753,
    30767, 31772, 32768, 33754, 34729, 35693, 36647, 37590, 38521, 39441, 40348, 41243, 42126,
    42995, 43852, 44695, 45525, 46341, 47143, 47930, 48703, 49461, 50203, 50931, 51643, 52339,
    53020, 53684, 54332, 54963, 55578, 56175, 56756, 57319, 57865, 58393, 58903, 59396, 59870,
    60326, 60764, 61183, 61584, 61966, 62328, 62672, 62997, 63303, 63589, 63856, 64104, 64332,
    64540, 64729, 64898, 65048, 65177, 65287, 65376, 65446, 65496, 65526, 65536,
];

/// `(sin, cos)` of `a` (1/64 degree), in 1/65536; the same on every platform.
pub fn sin_cos(a: i32) -> (i64, i64) {
    let a = i64::from(a).rem_euclid(360 * 64);
    let sin_q = |a: i64| -> i64 {
        // a in [0, 90 * 64].
        let d = (a / 64) as usize;
        let f = a % 64;
        let lo = SIN[d.min(90)];
        let hi = SIN[(d + 1).min(90)];
        lo + (hi - lo) * f / 64
    };
    let sin = |a: i64| -> i64 {
        let q = a / (90 * 64);
        let r = a % (90 * 64);
        match q {
            0 => sin_q(r),
            1 => sin_q(90 * 64 - r),
            2 => -sin_q(r),
            _ => -sin_q(90 * 64 - r),
        }
    };
    (sin(a), sin((a + 90 * 64).rem_euclid(360 * 64)))
}

/// An offset along one axis: `px` (1/64 px) plus `w` and `h` (1/64 %) of the border box's
/// width and height.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Shift {
    /// Absolute part, 1/64 px.
    pub px: i64,
    /// Part relative to the border box width, 1/64 %.
    pub w: i64,
    /// Part relative to the border box height, 1/64 %.
    pub h: i64,
}

impl Shift {
    fn add(self, o: Shift) -> Shift {
        let c = |a: i64, b: i64| a.saturating_add(b).clamp(-MAX_SHIFT, MAX_SHIFT);
        Shift {
            px: c(self.px, o.px),
            w: c(self.w, o.w),
            h: c(self.h, o.h),
        }
    }

    fn scale(self, f: i64) -> Shift {
        let m = |v: i64| (i128::from(v) * i128::from(f) / i128::from(ONE)) as i64;
        Shift {
            px: m(self.px),
            w: m(self.w),
            h: m(self.h),
        }
    }

    /// The offset in 1/64 px for a `w` x `h` border box (1/64 px).
    pub fn resolve(self, w: i32, h: i32) -> i64 {
        self.px
            .saturating_add(i64::from(w).saturating_mul(self.w) / 6400)
            .saturating_add(i64::from(h).saturating_mul(self.h) / 6400)
    }

    fn of(l: Length, horizontal: bool) -> Shift {
        let (px, p) = match l {
            Length::Px(v) => (v, 0),
            Length::Percent(p) => (0, p),
            Length::Calc(v, p) => (v, p),
            Length::Auto => (0, 0),
        };
        let (px, p) = (i64::from(px), i64::from(p));
        if horizontal {
            Shift { px, w: p, h: 0 }
        } else {
            Shift { px, w: 0, h: p }
        }
    }
}

/// An affine transform: `x' = a x + c y + tx`, `y' = b x + d y + ty`, with the linear part
/// in 1/65536 and the translation as [`Shift`]s.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Transform {
    /// `[a, b, c, d]`, 1/65536.
    pub linear: [i64; 4],
    /// Translation along x.
    pub tx: Shift,
    /// Translation along y.
    pub ty: Shift,
}

impl Default for Transform {
    fn default() -> Self {
        Transform::IDENTITY
    }
}

impl Transform {
    /// The identity.
    pub const IDENTITY: Transform = Transform {
        linear: [ONE, 0, 0, ONE],
        tx: Shift { px: 0, w: 0, h: 0 },
        ty: Shift { px: 0, w: 0, h: 0 },
    };

    /// `self · o` (`o` applies first).
    pub fn then(self, o: &Transform) -> Transform {
        let [a, b, c, d] = self.linear;
        let [e, f, g, h] = o.linear;
        let m = |x: i64, y: i64, z: i64, w: i64| {
            ((i128::from(x) * i128::from(y) + i128::from(z) * i128::from(w)) / i128::from(ONE))
                .clamp(-i128::from(MAX_FACTOR * ONE), i128::from(MAX_FACTOR * ONE))
                as i64
        };
        Transform {
            linear: [m(a, e, c, f), m(b, e, d, f), m(a, g, c, h), m(b, g, d, h)],
            tx: self.tx.add(o.tx.scale(a)).add(o.ty.scale(c)),
            ty: self.ty.add(o.tx.scale(b)).add(o.ty.scale(d)),
        }
    }

    /// `true` for the identity.
    pub fn is_identity(&self) -> bool {
        *self == Transform::IDENTITY
    }

    /// `true` if the linear part maps the plane to a line or a point (nothing is visible).
    pub fn is_degenerate(&self) -> bool {
        let [a, b, c, d] = self.linear;
        i128::from(a) * i128::from(d) - i128::from(b) * i128::from(c) == 0
    }

    fn linear(linear: [i64; 4]) -> Transform {
        Transform {
            linear,
            ..Transform::IDENTITY
        }
    }

    fn translate(x: Length, y: Length) -> Transform {
        Transform {
            tx: Shift::of(x, true),
            ty: Shift::of(y, false),
            ..Transform::IDENTITY
        }
    }

    fn scale(x: i64, y: i64) -> Transform {
        Transform::linear([x, 0, 0, y])
    }

    fn rotate(a: i32) -> Transform {
        let (s, c) = sin_cos(a);
        Transform::linear([c, s, -s, c])
    }

    fn skew(ax: i32, ay: i32) -> Transform {
        Transform::linear([ONE, tan(ay), tan(ax), ONE])
    }
}

/// `tan(a)` (1/64 degree) in 1/65536, bounded.
fn tan(a: i32) -> i64 {
    let (s, c) = sin_cos(a);
    if c == 0 {
        return if s >= 0 {
            MAX_FACTOR * ONE
        } else {
            -MAX_FACTOR * ONE
        };
    }
    (s * ONE / c).clamp(-MAX_FACTOR * ONE, MAX_FACTOR * ONE)
}

fn ident(items: &[Item], k: usize) -> Option<&str> {
    match items.get(k)? {
        Item::Token(Token::Ident(i)) => Some(i),
        _ => None,
    }
}

/// Non-whitespace sibling components of `s..e`.
fn comps(items: &[Item], s: usize, e: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let mut k = s;
    let e = e.min(items.len());
    while k < e {
        if !items[k].is_ws() {
            out.push(k);
        }
        k = next_sibling(items, k);
    }
    out
}

/// A `<number>` or `<percentage>` as a factor (1/65536).
fn factor(items: &[Item], k: usize) -> Option<i64> {
    let v = match items.get(k)? {
        Item::Token(Token::Number(n)) => n.value,
        Item::Token(Token::Percentage(n)) => n.value / 100.0,
        _ => return None,
    };
    if !v.is_finite() {
        return None;
    }
    let m = MAX_FACTOR as f64;
    Some((v.clamp(-m, m) * ONE as f64).round() as i64)
}

/// A `<number>` in px (1/64 px), as in `matrix()`.
fn px_number(items: &[Item], k: usize) -> Option<Length> {
    match items.get(k)? {
        Item::Token(Token::Number(n)) if n.value.is_finite() => {
            let v = (n.value * 64.0).clamp(-(MAX_SHIFT as f64), MAX_SHIFT as f64);
            Some(Length::Px(v.round() as i32))
        }
        _ => None,
    }
}

/// An `<angle>` (or unitless 0) in 1/64 degree.
fn angle(items: &[Item], k: usize) -> Option<i32> {
    crate::decor::angle(items, k)
}

/// Arguments of function block `k`, separated by commas (whitespace-separated ones are
/// accepted too).
fn args(items: &[Item], k: usize) -> Vec<usize> {
    let (s, e) = crate::syntax::block_contents(items, k);
    comps(items, s, e)
        .into_iter()
        .filter(|&a| !matches!(items[a], Item::Token(Token::Comma)))
        .collect()
}

/// One transform function.
fn function(items: &[Item], k: usize, len: LenFn<'_>) -> Option<Transform> {
    let Item::Block {
        kind: BlockKind::Function(name),
        ..
    } = items.get(k)?
    else {
        return None;
    };
    let a = args(items, k);
    let l = |i: usize| a.get(i).and_then(|&x| len(items, x));
    let f = |i: usize| a.get(i).and_then(|&x| factor(items, x));
    let ang = |i: usize| a.get(i).and_then(|&x| angle(items, x));
    let zero = Length::Px(0);
    let n = a.len();
    let t = match name.to_ascii_lowercase().as_str() {
        "translate" if n == 1 => Transform::translate(l(0)?, zero),
        "translate" if n == 2 => Transform::translate(l(0)?, l(1)?),
        "translatex" if n == 1 => Transform::translate(l(0)?, zero),
        "translatey" if n == 1 => Transform::translate(zero, l(0)?),
        "translatez" if n == 1 => {
            l(0)?;
            Transform::IDENTITY
        }
        "translate3d" if n == 3 => {
            l(2)?;
            Transform::translate(l(0)?, l(1)?)
        }
        "scale" if n == 1 => {
            let s = f(0)?;
            Transform::scale(s, s)
        }
        "scale" if n == 2 => Transform::scale(f(0)?, f(1)?),
        "scalex" if n == 1 => Transform::scale(f(0)?, ONE),
        "scaley" if n == 1 => Transform::scale(ONE, f(0)?),
        "scalez" if n == 1 => {
            f(0)?;
            Transform::IDENTITY
        }
        "scale3d" if n == 3 => {
            f(2)?;
            Transform::scale(f(0)?, f(1)?)
        }
        "rotate" | "rotatez" if n == 1 => Transform::rotate(ang(0)?),
        "rotatex" | "rotatey" if n == 1 => {
            ang(0)?;
            Transform::IDENTITY
        }
        "rotate3d" if n == 4 => {
            let (x, y, z) = (f(0)?, f(1)?, f(2)?);
            let r = ang(3)?;
            if x == 0 && y == 0 && z != 0 {
                Transform::rotate(if z > 0 { r } else { -r })
            } else {
                Transform::IDENTITY
            }
        }
        "skew" if n == 1 => Transform::skew(ang(0)?, 0),
        "skew" if n == 2 => Transform::skew(ang(0)?, ang(1)?),
        "skewx" if n == 1 => Transform::skew(ang(0)?, 0),
        "skewy" if n == 1 => Transform::skew(0, ang(0)?),
        "perspective" if n == 1 => {
            if !ident(items, a[0]).is_some_and(|i| i.eq_ignore_ascii_case("none")) {
                l(0)?;
            }
            Transform::IDENTITY
        }
        "matrix" if n == 6 => {
            let num = |i: usize| a.get(i).and_then(|&x| px_number(items, x));
            Transform {
                linear: [f(0)?, f(1)?, f(2)?, f(3)?],
                ..Transform::translate(num(4)?, num(5)?)
            }
        }
        "matrix3d" if n == 16 => {
            let num = |i: usize| a.get(i).and_then(|&x| px_number(items, x));
            for i in [2, 3, 6, 7, 8, 9, 10, 11, 14, 15] {
                f(i)?;
            }
            Transform {
                linear: [f(0)?, f(1)?, f(4)?, f(5)?],
                ..Transform::translate(num(12)?, num(13)?)
            }
        }
        _ => return None,
    };
    Some(t)
}

/// `transform`: `none` or a list of transform functions, composed left to right.
pub(crate) fn parse_transform(
    items: &[Item],
    s: usize,
    e: usize,
    len: LenFn<'_>,
) -> Option<Transform> {
    let c = comps(items, s, e);
    match c.as_slice() {
        [] => return None,
        [k] if ident(items, *k).is_some_and(|i| i.eq_ignore_ascii_case("none")) => {
            return Some(Transform::IDENTITY);
        }
        _ => {}
    }
    if c.len() > MAX_FUNCTIONS {
        return None;
    }
    let mut t = Transform::IDENTITY;
    for k in c {
        t = t.then(&function(items, k, len)?);
    }
    Some(t)
}

/// `translate`: `none` or `<length-percentage> [<length-percentage> <length>?]?`.
pub(crate) fn parse_translate(
    items: &[Item],
    s: usize,
    e: usize,
    len: LenFn<'_>,
) -> Option<Transform> {
    let c = comps(items, s, e);
    let l = |i: usize| c.get(i).and_then(|&x| len(items, x));
    match c.len() {
        1 if ident(items, c[0]).is_some_and(|i| i.eq_ignore_ascii_case("none")) => {
            Some(Transform::IDENTITY)
        }
        1 => Some(Transform::translate(l(0)?, Length::Px(0))),
        2 => Some(Transform::translate(l(0)?, l(1)?)),
        3 => {
            l(2)?;
            Some(Transform::translate(l(0)?, l(1)?))
        }
        _ => None,
    }
}

/// `scale`: `none` or one to three `<number>`/`<percentage>` factors.
pub(crate) fn parse_scale(items: &[Item], s: usize, e: usize) -> Option<Transform> {
    let c = comps(items, s, e);
    let f = |i: usize| c.get(i).and_then(|&x| factor(items, x));
    match c.len() {
        1 if ident(items, c[0]).is_some_and(|i| i.eq_ignore_ascii_case("none")) => {
            Some(Transform::IDENTITY)
        }
        1 => {
            let v = f(0)?;
            Some(Transform::scale(v, v))
        }
        2 => Some(Transform::scale(f(0)?, f(1)?)),
        3 => {
            f(2)?;
            Some(Transform::scale(f(0)?, f(1)?))
        }
        _ => None,
    }
}

/// `rotate`: `none`, an angle, or an axis (`x`, `y`, `z` or three numbers) and an angle;
/// only rotation about z changes anything here.
pub(crate) fn parse_rotate(items: &[Item], s: usize, e: usize) -> Option<Transform> {
    let c = comps(items, s, e);
    let named = |k: usize| ident(items, k).map(str::to_ascii_lowercase);
    match c.as_slice() {
        [k] if named(*k).as_deref() == Some("none") => Some(Transform::IDENTITY),
        [k] => Some(Transform::rotate(angle(items, *k)?)),
        [x, y] => {
            // An axis name and an angle, in either order.
            let (axis, a) = match (named(*x), named(*y)) {
                (Some(n), None) => (n, angle(items, *y)?),
                (None, Some(n)) => (n, angle(items, *x)?),
                _ => return None,
            };
            match axis.as_str() {
                "z" => Some(Transform::rotate(a)),
                "x" | "y" => Some(Transform::IDENTITY),
                _ => None,
            }
        }
        [x, y, z, r] => {
            let (fx, fy, fz) = (factor(items, *x)?, factor(items, *y)?, factor(items, *z)?);
            let a = angle(items, *r)?;
            Some(if fx == 0 && fy == 0 && fz != 0 {
                Transform::rotate(if fz > 0 { a } else { -a })
            } else {
                Transform::IDENTITY
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::tokenize_items;

    fn len(items: &[Item], k: usize) -> Option<Length> {
        match items.get(k)? {
            Item::Token(Token::Dimension(n, u)) if u.eq_ignore_ascii_case("px") => {
                Some(Length::Px((n.value * 64.0) as i32))
            }
            Item::Token(Token::Percentage(n)) => Some(Length::Percent((n.value * 64.0) as i32)),
            Item::Token(Token::Number(n)) if n.value == 0.0 => Some(Length::Px(0)),
            _ => None,
        }
    }

    fn t(src: &str) -> Option<Transform> {
        let (items, _) = tokenize_items(src, 4096, 16);
        parse_transform(&items, 0, items.len(), &len)
    }

    #[test]
    fn translate_percentages_and_composition() {
        let x = t("translate(-50%, -50%)").unwrap();
        assert_eq!(
            x.tx,
            Shift {
                px: 0,
                w: -3200,
                h: 0
            }
        );
        assert_eq!(
            x.ty,
            Shift {
                px: 0,
                w: 0,
                h: -3200
            }
        );
        assert_eq!(x.tx.resolve(6400, 3200), -3200);
        // Scale first, then translate: the translation is scaled.
        let y = t("scale(2) translateX(10px)").unwrap();
        assert_eq!(y.tx.px, 1280);
        assert_eq!(y.linear, [2 * ONE, 0, 0, 2 * ONE]);
        // A quarter turn maps the x shift onto y.
        let z = t("rotate(90deg) translateX(10px)").unwrap();
        assert_eq!((z.tx.px, z.ty.px), (0, 640));
    }

    #[test]
    fn degenerate_and_invalid() {
        assert!(t("scaleX(0)").unwrap().is_degenerate());
        assert!(t("none").unwrap().is_identity());
        assert!(t("translateZ(4px) rotateY(30deg)").unwrap().is_identity());
        assert_eq!(t("translate(1px, 2px, 3px)"), None);
        assert_eq!(t("wobble(2)"), None);
        assert_eq!(t("scale(2) 4px"), None);
    }

    #[test]
    fn individual_properties() {
        let (items, _) = tokenize_items("10px 20%", 4096, 16);
        let v = parse_translate(&items, 0, items.len(), &len).unwrap();
        assert_eq!((v.tx.px, v.ty.h), (640, 1280));
        let (items, _) = tokenize_items("z 90deg", 4096, 16);
        let r = parse_rotate(&items, 0, items.len()).unwrap();
        assert_eq!(r.linear, [0, ONE, -ONE, 0]);
        let (items, _) = tokenize_items("150%", 4096, 16);
        let s = parse_scale(&items, 0, items.len()).unwrap();
        assert_eq!(s.linear[0], ONE * 3 / 2);
    }
}
