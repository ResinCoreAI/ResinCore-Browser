//! Transforms (modern-css design §7): `transform`, `translate`, `rotate` and `scale`, plus the
//! 3D placement properties `transform-origin`, `perspective`, `perspective-origin` and
//! `backface-visibility`.
//!
//! Values are kept in the sheet as items ([`crate::sheet::Value::Tokens`]) and composed when
//! computed into one affine [`Transform`], in integer arithmetic so every platform gets the
//! same matrix: angles go through a sine table at whole degrees (linear in between).
//!
//! 3D functions keep their 2D part in [`Transform`] (`translate3d`, `scale3d` and `matrix3d`
//! drop z; `translateZ`, `scaleZ`, `perspective`, `rotateX`, `rotateY` and `rotate3d` about
//! any axis but z are the identity there). A list with a 3D function is kept whole as
//! [`Op3`]s too: paint builds its 4x4 matrix ([`Space3d`]) once the border box is known and
//! projects the box flat (one box at a time; `transform-style: preserve-3d` is not kept).

use std::sync::Arc;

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

/// An `<angle>` (or unitless 0, or a math function of angles) in 1/64 degree.
fn angle(items: &[Item], k: usize) -> Option<i32> {
    if crate::calc::is_math(items, k) {
        let v = crate::calc::eval_angle(items, k)?.rem_euclid(360.0);
        return v.is_finite().then(|| (v * 64.0).round() as i32);
    }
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

/// A `<length>` that must be absolute (no percentage): 1/64 px.
fn depth(l: Length) -> Option<i64> {
    match l {
        Length::Px(v) | Length::Calc(v, 0) => Some(i64::from(v)),
        _ => None,
    }
}

/// One transform function: its 2D part, the function as 3D placement keeps it, and whether
/// it reaches into 3D.
fn function(items: &[Item], k: usize, len: LenFn<'_>) -> Option<(Transform, Op3, bool)> {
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
    let flat = |t: Transform| Some((t, Op3::Flat(t), false));
    match name.to_ascii_lowercase().as_str() {
        "translate" if n == 1 => flat(Transform::translate(l(0)?, zero)),
        "translate" if n == 2 => flat(Transform::translate(l(0)?, l(1)?)),
        "translatex" if n == 1 => flat(Transform::translate(l(0)?, zero)),
        "translatey" if n == 1 => flat(Transform::translate(zero, l(0)?)),
        "translatez" if n == 1 => {
            let z = depth(l(0)?)?;
            Some((Transform::IDENTITY, Op3::translate(zero, zero, z), true))
        }
        "translate3d" if n == 3 => {
            let z = depth(l(2)?)?;
            let (x, y) = (l(0)?, l(1)?);
            Some((Transform::translate(x, y), Op3::translate(x, y, z), true))
        }
        "scale" if n == 1 => {
            let s = f(0)?;
            flat(Transform::scale(s, s))
        }
        "scale" if n == 2 => flat(Transform::scale(f(0)?, f(1)?)),
        "scalex" if n == 1 => flat(Transform::scale(f(0)?, ONE)),
        "scaley" if n == 1 => flat(Transform::scale(ONE, f(0)?)),
        "scalez" if n == 1 => Some((Transform::IDENTITY, Op3::Scale([ONE, ONE, f(0)?]), true)),
        "scale3d" if n == 3 => {
            let (x, y, z) = (f(0)?, f(1)?, f(2)?);
            Some((Transform::scale(x, y), Op3::Scale([x, y, z]), true))
        }
        "rotate" | "rotatez" if n == 1 => flat(Transform::rotate(ang(0)?)),
        "rotatex" if n == 1 => Some((Transform::IDENTITY, Op3::rotate([ONE, 0, 0], ang(0)?), true)),
        "rotatey" if n == 1 => Some((Transform::IDENTITY, Op3::rotate([0, ONE, 0], ang(0)?), true)),
        "rotate3d" if n == 4 => rotate3d([f(0)?, f(1)?, f(2)?], ang(3)?),
        "skew" if n == 1 => flat(Transform::skew(ang(0)?, 0)),
        "skew" if n == 2 => flat(Transform::skew(ang(0)?, ang(1)?)),
        "skewx" if n == 1 => flat(Transform::skew(ang(0)?, 0)),
        "skewy" if n == 1 => flat(Transform::skew(0, ang(0)?)),
        "perspective" if n == 1 => {
            let d = if ident(items, a[0]).is_some_and(|i| i.eq_ignore_ascii_case("none")) {
                None
            } else {
                let d = depth(l(0)?)?;
                if d < 0 {
                    return None;
                }
                Some(d.min(MAX_SHIFT))
            };
            Some((Transform::IDENTITY, Op3::Perspective(d), true))
        }
        "matrix" if n == 6 => {
            let num = |i: usize| a.get(i).and_then(|&x| px_number(items, x));
            flat(Transform {
                linear: [f(0)?, f(1)?, f(2)?, f(3)?],
                ..Transform::translate(num(4)?, num(5)?)
            })
        }
        "matrix3d" if n == 16 => {
            let num = |i: usize| a.get(i).and_then(|&x| px_number(items, x));
            let mut m = [0i64; 16];
            for (i, v) in m.iter_mut().enumerate() {
                *v = f(i)?;
            }
            let t = Transform {
                linear: [m[0], m[1], m[4], m[5]],
                ..Transform::translate(num(12)?, num(13)?)
            };
            // Flat when z neither feeds x, y and w nor comes out of them, and w stays 1.
            let is_3d = [2, 3, 6, 7, 8, 9, 11, 14].iter().any(|&i| m[i] != 0)
                || m[10] != ONE
                || m[15] != ONE;
            if is_3d {
                Some((t, Op3::Matrix(m), true))
            } else {
                flat(t)
            }
        }
        _ => None,
    }
}

/// `rotate3d()` (and `rotate` with an axis): about z alone it is a 2D rotation.
fn rotate3d(axis: [i64; 3], a: i32) -> Option<(Transform, Op3, bool)> {
    let [x, y, z] = axis;
    if x == 0 && y == 0 {
        let t = match z.signum() {
            1 => Transform::rotate(a),
            -1 => Transform::rotate(-a),
            _ => Transform::IDENTITY,
        };
        return Some((t, Op3::Flat(t), false));
    }
    Some((Transform::IDENTITY, Op3::rotate(axis, a), true))
}

/// A parsed transform list: the 2D transform (what layout and 2D painting use) and, when a
/// function reaches into 3D, every function for 3D placement.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Parsed {
    /// The 2D part.
    pub flat: Transform,
    /// The functions in order, when one of them is 3D.
    pub ops: Option<Arc<[Op3]>>,
}

impl Parsed {
    fn flat(flat: Transform) -> Parsed {
        Parsed { flat, ops: None }
    }

    fn one(t: (Transform, Op3, bool)) -> Parsed {
        Parsed {
            flat: t.0,
            ops: t.2.then(|| Arc::from(vec![t.1])),
        }
    }
}

/// `transform`: `none` or a list of transform functions, composed left to right.
pub(crate) fn parse_transform(
    items: &[Item],
    s: usize,
    e: usize,
    len: LenFn<'_>,
) -> Option<Transform> {
    parse_transform_3d(items, s, e, len).map(|p| p.flat)
}

/// [`parse_transform`] keeping the 3D functions.
pub(crate) fn parse_transform_3d(
    items: &[Item],
    s: usize,
    e: usize,
    len: LenFn<'_>,
) -> Option<Parsed> {
    let c = comps(items, s, e);
    match c.as_slice() {
        [] => return None,
        [k] if ident(items, *k).is_some_and(|i| i.eq_ignore_ascii_case("none")) => {
            return Some(Parsed::flat(Transform::IDENTITY));
        }
        _ => {}
    }
    if c.len() > MAX_FUNCTIONS {
        return None;
    }
    let mut t = Transform::IDENTITY;
    let mut ops = Vec::with_capacity(c.len());
    let mut is_3d = false;
    for k in c {
        let (f, op, three) = function(items, k, len)?;
        t = t.then(&f);
        ops.push(op);
        is_3d |= three;
    }
    Some(Parsed {
        flat: t,
        ops: is_3d.then(|| Arc::from(ops)),
    })
}

/// `translate`: `none` or `<length-percentage> [<length-percentage> <length>?]?`.
pub(crate) fn parse_translate(
    items: &[Item],
    s: usize,
    e: usize,
    len: LenFn<'_>,
) -> Option<Transform> {
    parse_translate_3d(items, s, e, len).map(|p| p.flat)
}

/// [`parse_translate`] keeping a z offset.
pub(crate) fn parse_translate_3d(
    items: &[Item],
    s: usize,
    e: usize,
    len: LenFn<'_>,
) -> Option<Parsed> {
    let c = comps(items, s, e);
    let l = |i: usize| c.get(i).and_then(|&x| len(items, x));
    match c.len() {
        1 if ident(items, c[0]).is_some_and(|i| i.eq_ignore_ascii_case("none")) => {
            Some(Parsed::flat(Transform::IDENTITY))
        }
        1 => Some(Parsed::flat(Transform::translate(l(0)?, Length::Px(0)))),
        2 => Some(Parsed::flat(Transform::translate(l(0)?, l(1)?))),
        3 => {
            let (x, y, z) = (l(0)?, l(1)?, depth(l(2)?)?);
            let t = Transform::translate(x, y);
            Some(if z == 0 {
                Parsed::flat(t)
            } else {
                Parsed::one((t, Op3::translate(x, y, z), true))
            })
        }
        _ => None,
    }
}

/// `scale`: `none` or one to three `<number>`/`<percentage>` factors.
pub(crate) fn parse_scale(items: &[Item], s: usize, e: usize) -> Option<Transform> {
    parse_scale_3d(items, s, e).map(|p| p.flat)
}

/// [`parse_scale`] keeping a z factor.
pub(crate) fn parse_scale_3d(items: &[Item], s: usize, e: usize) -> Option<Parsed> {
    let c = comps(items, s, e);
    let f = |i: usize| c.get(i).and_then(|&x| factor(items, x));
    match c.len() {
        1 if ident(items, c[0]).is_some_and(|i| i.eq_ignore_ascii_case("none")) => {
            Some(Parsed::flat(Transform::IDENTITY))
        }
        1 => {
            let v = f(0)?;
            Some(Parsed::flat(Transform::scale(v, v)))
        }
        2 => Some(Parsed::flat(Transform::scale(f(0)?, f(1)?))),
        3 => {
            let (x, y, z) = (f(0)?, f(1)?, f(2)?);
            let t = Transform::scale(x, y);
            Some(if z == ONE {
                Parsed::flat(t)
            } else {
                Parsed::one((t, Op3::Scale([x, y, z]), true))
            })
        }
        _ => None,
    }
}

/// `rotate`: `none`, an angle, or an axis (`x`, `y`, `z` or three numbers) and an angle.
pub(crate) fn parse_rotate(items: &[Item], s: usize, e: usize) -> Option<Transform> {
    parse_rotate_3d(items, s, e).map(|p| p.flat)
}

/// [`parse_rotate`] keeping rotations about other axes than z.
pub(crate) fn parse_rotate_3d(items: &[Item], s: usize, e: usize) -> Option<Parsed> {
    let c = comps(items, s, e);
    let named = |k: usize| ident(items, k).map(str::to_ascii_lowercase);
    match c.as_slice() {
        [k] if named(*k).as_deref() == Some("none") => Some(Parsed::flat(Transform::IDENTITY)),
        [k] => Some(Parsed::flat(Transform::rotate(angle(items, *k)?))),
        [x, y] => {
            // An axis name and an angle, in either order.
            let (axis, a) = match (named(*x), named(*y)) {
                (Some(n), None) => (n, angle(items, *y)?),
                (None, Some(n)) => (n, angle(items, *x)?),
                _ => return None,
            };
            let axis = match axis.as_str() {
                "x" => [ONE, 0, 0],
                "y" => [0, ONE, 0],
                "z" => [0, 0, ONE],
                _ => return None,
            };
            Some(Parsed::one(rotate3d(axis, a)?))
        }
        [x, y, z, r] => {
            let (fx, fy, fz) = (factor(items, *x)?, factor(items, *y)?, factor(items, *z)?);
            Some(Parsed::one(rotate3d([fx, fy, fz], angle(items, *r)?)?))
        }
        _ => None,
    }
}

// ------------------------------------------------------------------------- 3D placement

/// One transform function as 3D placement keeps it (CSS Transforms 2 §13): translations may
/// hold percentages of the border box, so the matrix is built once the box is known
/// ([`Op3::matrix`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Op3 {
    /// A 2D function, as its affine transform.
    Flat(Transform),
    /// `translate3d()` / `translateZ()`: x and y as in 2D, z in 1/64 px.
    Translate {
        /// Offset along x.
        x: Shift,
        /// Offset along y.
        y: Shift,
        /// Offset along z, 1/64 px.
        z: i64,
    },
    /// `scale3d()` / `scaleZ()`: factors along x, y, z in 1/65536.
    Scale([i64; 3]),
    /// `rotateX()`, `rotateY()`, `rotate3d()`: axis (any length, 1/65536) and angle
    /// (1/64 degree, clockwise looking along the axis towards the origin).
    Rotate {
        /// Rotation axis.
        axis: [i64; 3],
        /// Angle, 1/64 degree.
        angle: i32,
    },
    /// `perspective()`: distance in 1/64 px, `None` for `none`.
    Perspective(Option<i64>),
    /// `matrix3d()`, its 16 numbers in CSS (column-major) order, 1/65536 each.
    Matrix([i64; 16]),
}

/// A 4x4 matrix in row-major order acting on column vectors: `x' = m[0] x + m[1] y + m[2] z
/// + m[3] w`, and so on. Lengths are in CSS px.
///
/// Only `+`, `-`, `*`, `/` and `sqrt` of `f64` build it (sines come from the table behind
/// [`sin_cos`]), all correctly rounded in IEEE 754, so every platform gets the same bits.
pub type Mat4 = [f64; 16];

/// The identity [`Mat4`].
pub const MAT4_IDENTITY: Mat4 = [
    1.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 1.0, 0.0, //
    0.0, 0.0, 0.0, 1.0,
];

/// `a · b` (`b` applies first).
pub fn mat4_mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut m = [0.0; 16];
    for r in 0..4 {
        for c in 0..4 {
            let mut v = 0.0;
            for k in 0..4 {
                v += a[r * 4 + k] * b[k * 4 + c];
            }
            m[r * 4 + c] = v;
        }
    }
    m
}

/// A translation by (`x`, `y`, `z`) px.
pub fn mat4_translate(x: f64, y: f64, z: f64) -> Mat4 {
    let mut m = MAT4_IDENTITY;
    m[3] = x;
    m[7] = y;
    m[11] = z;
    m
}

/// `perspective(d)` for `d` px (at least 1 px, CSS Transforms 2 §6.1).
pub fn mat4_perspective(d: f64) -> Mat4 {
    let mut m = MAT4_IDENTITY;
    m[14] = -1.0 / d.max(1.0);
    m
}

/// The plane `z = 0` of `m` as a 3x3 homography, row-major on `(x, y, 1)`: the third row
/// and column of `m` (what z feeds and what comes out as z) drop out.
pub fn mat4_flatten(m: &Mat4) -> [f64; 9] {
    [m[0], m[1], m[3], m[4], m[5], m[7], m[12], m[13], m[15]]
}

/// Determinant of a row-major 3x3 matrix.
pub fn mat3_det(m: &[f64; 9]) -> f64 {
    m[0] * (m[4] * m[8] - m[5] * m[7]) - m[1] * (m[3] * m[8] - m[5] * m[6])
        + m[2] * (m[3] * m[7] - m[4] * m[6])
}

/// Determinant of a [`Mat4`] (cofactor expansion along the first row).
pub fn mat4_det(m: &Mat4) -> f64 {
    let minor = |c: usize| -> f64 {
        let mut k = [0.0; 9];
        let mut i = 0;
        for r in 1..4 {
            for cc in 0..4 {
                if cc != c {
                    k[i] = m[r * 4 + cc];
                    i += 1;
                }
            }
        }
        mat3_det(&k)
    };
    m[0] * minor(0) - m[1] * minor(1) + m[2] * minor(2) - m[3] * minor(3)
}

/// `true` if a box placed by `m` shows its back (CSS Transforms 2 §11): its normal
/// `(0, 0, 1, 0)` under the inverse transpose of `m` points away from the viewer. That z is
/// `inverse(m)[2][2]`, the cofactor that [`mat4_flatten`] keeps over the determinant, so a
/// mirror in the plane (`scaleX(-1)`) still faces the viewer.
pub fn mat4_back_facing(m: &Mat4) -> bool {
    mat3_det(&mat4_flatten(m)) * mat4_det(m) < 0.0
}

fn fixed(v: i64) -> f64 {
    v as f64 / ONE as f64
}

/// 1/64 px to px.
fn px(v: i64) -> f64 {
    v as f64 / 64.0
}

impl Op3 {
    fn translate(x: Length, y: Length, z: i64) -> Op3 {
        Op3::Translate {
            x: Shift::of(x, true),
            y: Shift::of(y, false),
            z: z.clamp(-MAX_SHIFT, MAX_SHIFT),
        }
    }

    fn rotate(axis: [i64; 3], angle: i32) -> Op3 {
        Op3::Rotate { axis, angle }
    }

    /// The matrix of the function for a border box of `w` x `h` (1/64 px).
    pub fn matrix(&self, w: i32, h: i32) -> Mat4 {
        match *self {
            Op3::Flat(t) => {
                let [a, b, c, d] = t.linear.map(fixed);
                let (tx, ty) = (px(t.tx.resolve(w, h)), px(t.ty.resolve(w, h)));
                [
                    a, c, 0.0, tx, //
                    b, d, 0.0, ty, //
                    0.0, 0.0, 1.0, 0.0, //
                    0.0, 0.0, 0.0, 1.0,
                ]
            }
            Op3::Translate { x, y, z } => {
                mat4_translate(px(x.resolve(w, h)), px(y.resolve(w, h)), px(z))
            }
            Op3::Scale([x, y, z]) => {
                let mut m = MAT4_IDENTITY;
                m[0] = fixed(x);
                m[5] = fixed(y);
                m[10] = fixed(z);
                m
            }
            Op3::Rotate { axis, angle } => {
                let [x, y, z] = axis.map(fixed);
                let n = (x * x + y * y + z * z).sqrt();
                if !(n > 0.0 && n.is_finite()) {
                    return MAT4_IDENTITY;
                }
                let (x, y, z) = (x / n, y / n, z / n);
                let (s, c) = sin_cos(angle);
                let (s, c) = (fixed(s), fixed(c));
                let t = 1.0 - c;
                // Rodrigues' formula: c I + s [k]x + (1 - c) k kT.
                [
                    c + t * x * x,
                    t * x * y - s * z,
                    t * x * z + s * y,
                    0.0,
                    t * x * y + s * z,
                    c + t * y * y,
                    t * y * z - s * x,
                    0.0,
                    t * x * z - s * y,
                    t * y * z + s * x,
                    c + t * z * z,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                ]
            }
            Op3::Perspective(None) => MAT4_IDENTITY,
            Op3::Perspective(Some(d)) => mat4_perspective(px(d)),
            Op3::Matrix(m) => {
                let mut out = [0.0; 16];
                for r in 0..4 {
                    for c in 0..4 {
                        // CSS lists columns; the translation column is in px already.
                        out[r * 4 + c] = fixed(m[c * 4 + r]);
                    }
                }
                out
            }
        }
    }
}

/// The matrix of a function list (composed left to right) for a `w` x `h` border box.
pub fn ops_matrix(ops: &[Op3], w: i32, h: i32) -> Mat4 {
    ops.iter()
        .fold(MAT4_IDENTITY, |m, op| mat4_mul(&m, &op.matrix(w, h)))
}

/// A point of a box (`transform-origin`, `perspective-origin`): x and y against the border
/// box, z in 1/64 px.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Origin {
    /// Horizontal position.
    pub x: Length,
    /// Vertical position.
    pub y: Length,
    /// Depth, 1/64 px.
    pub z: i32,
}

impl Origin {
    /// `50% 50% 0`, the initial value.
    pub const CENTER: Origin = Origin {
        x: Length::Percent(50 * 64),
        y: Length::Percent(50 * 64),
        z: 0,
    };

    /// The point in px from the border box's top-left corner (`w`, `h` in 1/64 px).
    pub fn resolve(&self, w: i32, h: i32) -> (f64, f64, f64) {
        let r = |l: Length, b: i32| px(l.resolve(b).map_or(0, i64::from));
        (r(self.x, w), r(self.y, h), px(i64::from(self.z)))
    }
}

impl Default for Origin {
    fn default() -> Self {
        Origin::CENTER
    }
}

/// `transform-origin` (`z`: a depth may follow) or `perspective-origin`: one to three
/// positions, keywords in either order.
pub(crate) fn parse_origin(
    items: &[Item],
    s: usize,
    e: usize,
    len: LenFn<'_>,
    z: bool,
) -> Option<Origin> {
    #[derive(Clone, Copy, PartialEq)]
    enum P {
        H(Length),
        V(Length),
        C,
        L(Length),
    }
    let c = comps(items, s, e);
    let pct = |p: i32| Length::Percent(p * 64);
    let pos = |k: usize| -> Option<P> {
        if let Some(i) = ident(items, k) {
            return Some(match i.to_ascii_lowercase().as_str() {
                "left" => P::H(pct(0)),
                "right" => P::H(pct(100)),
                "top" => P::V(pct(0)),
                "bottom" => P::V(pct(100)),
                "center" => P::C,
                _ => return None,
            });
        }
        let l = len(items, k)?;
        (l != Length::Auto).then_some(P::L(l))
    };
    let as_x = |p: P| match p {
        P::H(l) | P::L(l) => Some(l),
        P::C => Some(pct(50)),
        P::V(_) => None,
    };
    let as_y = |p: P| match p {
        P::V(l) | P::L(l) => Some(l),
        P::C => Some(pct(50)),
        P::H(_) => None,
    };
    let (x, y) = match c.len() {
        1 => match pos(c[0])? {
            P::V(l) => (pct(50), l),
            p => (as_x(p)?, pct(50)),
        },
        2 | 3 => {
            let (a, b) = (pos(c[0])?, pos(c[1])?);
            match (as_x(a), as_y(b)) {
                (Some(x), Some(y)) => (x, y),
                // Two keywords may come in either order (`top left`).
                _ if !matches!(a, P::L(_)) && !matches!(b, P::L(_)) => (as_x(b)?, as_y(a)?),
                _ => return None,
            }
        }
        _ => return None,
    };
    let z = match c.get(2) {
        None => 0,
        Some(&k) if z => {
            let d = depth(len(items, k)?)?;
            d.clamp(-MAX_SHIFT, MAX_SHIFT) as i32
        }
        Some(_) => return None,
    };
    Some(Origin { x, y, z })
}

/// `perspective`: `none` or a non-negative `<length>` (1/64 px).
pub(crate) fn parse_perspective(
    items: &[Item],
    s: usize,
    e: usize,
    len: LenFn<'_>,
) -> Option<Option<i32>> {
    match comps(items, s, e).as_slice() {
        [k] if ident(items, *k).is_some_and(|i| i.eq_ignore_ascii_case("none")) => Some(None),
        [k] => {
            let d = depth(len(items, *k)?)?;
            (d >= 0).then(|| Some(d.min(MAX_SHIFT) as i32))
        }
        _ => None,
    }
}

/// What 3D placement of one box needs from its computed style (CSS Transforms 2): its used
/// transform as functions, its origin and backface, and the perspective it gives its
/// children. Painted only when [`Space3d::ops`] or [`Space3d::perspective`] is set.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Space3d {
    /// The used transform (`translate`, `rotate`, `scale`, then `transform`) as functions,
    /// when one of them is 3D.
    pub ops: Option<Arc<[Op3]>>,
    /// The used 2D transform: its translation already moved the box in layout.
    pub flat: Transform,
    /// `transform-origin`.
    pub origin: Origin,
    /// `backface-visibility: hidden`.
    pub backface_hidden: bool,
    /// `perspective` (1/64 px) for the children, `None` for `none`.
    pub perspective: Option<i32>,
    /// `perspective-origin` (its z is 0).
    pub perspective_origin: Origin,
}

impl Space3d {
    /// The 3D placement of `cs`, `None` when it has no 3D function and no `perspective`.
    pub fn of(cs: &crate::ComputedStyle) -> Option<Space3d> {
        let [t, translate, rotate, scale] = &cs.transforms;
        // translate · rotate · scale · transform (CSS Transforms 2 §6).
        let flat = translate.then(rotate).then(scale).then(t);
        let ops = cs.transforms_3d.iter().any(Option::is_some).then(|| {
            let mut v = Vec::new();
            for i in [1, 2, 3, 0] {
                match &cs.transforms_3d[i] {
                    Some(o) => v.extend_from_slice(o),
                    None if !cs.transforms[i].is_identity() => v.push(Op3::Flat(cs.transforms[i])),
                    None => {}
                }
            }
            Arc::from(v)
        });
        (ops.is_some() || cs.perspective.is_some()).then_some(Space3d {
            ops,
            flat,
            origin: cs.transform_origin,
            backface_hidden: cs.backface_hidden,
            perspective: cs.perspective,
            perspective_origin: cs.perspective_origin,
        })
    }

    /// The box's transform about its origin, for a `w` x `h` border box (1/64 px) whose
    /// top-left corner is at (0, 0); `None` without 3D functions.
    pub fn matrix(&self, w: i32, h: i32) -> Option<Mat4> {
        let ops = self.ops.as_ref()?;
        let (ox, oy, oz) = self.origin.resolve(w, h);
        let m = mat4_mul(&mat4_translate(ox, oy, oz), &ops_matrix(ops, w, h));
        Some(mat4_mul(&m, &mat4_translate(-ox, -oy, -oz)))
    }

    /// The perspective the box gives its children, for a `w` x `h` border box (1/64 px)
    /// whose top-left corner is at (0, 0); `None` for `perspective: none`.
    pub fn perspective_matrix(&self, w: i32, h: i32) -> Option<Mat4> {
        let d = self.perspective?;
        let (ox, oy, _) = self.perspective_origin.resolve(w, h);
        let m = mat4_mul(
            &mat4_translate(ox, oy, 0.0),
            &mat4_perspective(px(i64::from(d))),
        );
        Some(mat4_mul(&m, &mat4_translate(-ox, -oy, 0.0)))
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

    fn t3(src: &str) -> Option<Parsed> {
        let (items, _) = tokenize_items(src, 4096, 16);
        parse_transform_3d(&items, 0, items.len(), &len)
    }

    fn ops(src: &str) -> Vec<Op3> {
        t3(src).unwrap().ops.expect("3D").to_vec()
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn every_3d_function_parses() {
        let px = |v: i64| v * 64;
        assert_eq!(
            ops("translate3d(1px, 50%, 3px)"),
            [Op3::Translate {
                x: Shift { px: 64, w: 0, h: 0 },
                y: Shift {
                    px: 0,
                    w: 0,
                    h: 3200
                },
                z: px(3)
            }]
        );
        assert_eq!(
            ops("translateZ(-4px)"),
            [Op3::Translate {
                x: Shift::default(),
                y: Shift::default(),
                z: px(-4)
            }]
        );
        assert_eq!(
            ops("scale3d(2, 1, 0.5)"),
            [Op3::Scale([2 * ONE, ONE, ONE / 2])]
        );
        assert_eq!(ops("scaleZ(3)"), [Op3::Scale([ONE, ONE, 3 * ONE])]);
        assert_eq!(
            ops("rotateX(10deg)"),
            [Op3::Rotate {
                axis: [ONE, 0, 0],
                angle: 640
            }]
        );
        assert_eq!(
            ops("rotateY(-6deg)"),
            [Op3::Rotate {
                axis: [0, ONE, 0],
                angle: 354 * 64
            }]
        );
        assert_eq!(
            ops("rotate3d(1, 1, 0, 0.25turn)"),
            [Op3::Rotate {
                axis: [ONE, ONE, 0],
                angle: 90 * 64
            }]
        );
        assert_eq!(
            ops("perspective(1600px)"),
            [Op3::Perspective(Some(px(1600)))]
        );
        assert_eq!(ops("perspective(none)"), [Op3::Perspective(None)]);
        let m = ops("matrix3d(1,0,0,0, 0,1,0,0, 0,0,1,-0.001, 10,20,30,1)");
        let Op3::Matrix(m) = m[0] else {
            panic!("{m:?}")
        };
        assert_eq!(
            (m[11], m[12], m[13], m[14]),
            (-66, 10 * ONE, 20 * ONE, 30 * ONE)
        );
        // A calc() angle, as rscraft writes it once its variables are substituted.
        assert_eq!(
            ops("rotateY(calc(-6deg + 0 * 4deg))"),
            [Op3::Rotate {
                axis: [0, ONE, 0],
                angle: 354 * 64
            }]
        );
        // 2D functions in a 3D list are kept as their affine transform.
        let mixed = ops("perspective(900px) rotateX(0deg) translateY(-4px)");
        assert_eq!(mixed.len(), 3);
        assert!(matches!(mixed[2], Op3::Flat(f) if f.ty.px == -256));
    }

    #[test]
    fn flat_lists_have_no_3d_part() {
        for src in [
            "translate(1px, 2px) rotate(3deg) scale(2) skew(4deg)",
            "rotate3d(0, 0, 1, 30deg)",
            "matrix3d(1,0,0,0, 0,1,0,0, 0,0,1,0, 5,6,0,1)",
            "none",
        ] {
            assert!(t3(src).unwrap().ops.is_none(), "{src}");
        }
        let m = t3("matrix3d(1,0,0,0, 0,1,0,0, 0,0,1,0, 5,6,0,1)").unwrap();
        assert_eq!((m.flat.tx.px, m.flat.ty.px), (320, 384));
        // A rotation about z through `rotate3d` is the 2D rotation.
        assert_eq!(
            t3("rotate3d(0, 0, -2, 90deg)").unwrap().flat.linear,
            [0, -ONE, ONE, 0]
        );
    }

    #[test]
    fn invalid_3d_functions() {
        for src in [
            "translateZ(10%)",
            "translate3d(1px, 2px)",
            "scale3d(1, 2)",
            "rotateX(10px)",
            "rotate3d(1, 0, 0)",
            "perspective(-1px)",
            "perspective(10%)",
            "matrix3d(1, 2, 3)",
        ] {
            assert_eq!(t3(src), None, "{src}");
        }
    }

    #[test]
    fn individual_3d_properties() {
        let (items, _) = tokenize_items("y 30deg", 4096, 16);
        let r = parse_rotate_3d(&items, 0, items.len()).unwrap();
        assert_eq!(
            r.ops.unwrap()[..],
            [Op3::Rotate {
                axis: [0, ONE, 0],
                angle: 30 * 64
            }]
        );
        let (items, _) = tokenize_items("1px 2px 3px", 4096, 16);
        let v = parse_translate_3d(&items, 0, items.len(), &len).unwrap();
        assert!(v.ops.is_some());
        assert_eq!(v.flat.tx.px, 64);
        let (items, _) = tokenize_items("1 1 2", 4096, 16);
        assert!(
            parse_scale_3d(&items, 0, items.len())
                .unwrap()
                .ops
                .is_some()
        );
        let (items, _) = tokenize_items("1 1 1", 4096, 16);
        assert!(
            parse_scale_3d(&items, 0, items.len())
                .unwrap()
                .ops
                .is_none()
        );
    }

    #[test]
    fn origins_and_perspective() {
        let o = |src: &str, z: bool| {
            let (items, _) = tokenize_items(src, 4096, 16);
            parse_origin(&items, 0, items.len(), &len, z)
        };
        let pct = |p: i32| Length::Percent(p * 64);
        // `transform-origin: 0` is the left edge, vertically centered.
        assert_eq!(
            o("0", true),
            Some(Origin {
                x: Length::Px(0),
                y: pct(50),
                z: 0
            })
        );
        assert_eq!(o("top", true).map(|o| (o.x, o.y)), Some((pct(50), pct(0))));
        assert_eq!(
            o("bottom right", true).map(|o| (o.x, o.y)),
            Some((pct(100), pct(100)))
        );
        assert_eq!(
            o("10px 20% 5px", true),
            Some(Origin {
                x: Length::Px(640),
                y: pct(20),
                z: 320
            })
        );
        assert_eq!(o("10px 20% 5px", false), None);
        assert_eq!(o("left right", true), None);
        assert_eq!(o("top 10px", true), None);
        let p = |src: &str| {
            let (items, _) = tokenize_items(src, 4096, 16);
            parse_perspective(&items, 0, items.len(), &len)
        };
        assert_eq!(p("none"), Some(None));
        assert_eq!(p("800px"), Some(Some(800 * 64)));
        assert_eq!(p("-1px"), None);
        assert_eq!(p("50%"), None);
    }

    /// `perspective(1600px) rotateY(-6deg)` with `transform-origin: 0 center` on a 600 x 350
    /// box: the left edge stays; the right edge (x = 600) turns `600 sin 6°` toward the
    /// viewer, so it moves right and grows by `1 / w` with `w = 1 - 600 sin 6° / 1600`.
    #[test]
    fn composed_matrix_projects_the_corners() {
        let space = Space3d {
            ops: t3("perspective(1600px) rotateY(-6deg)").unwrap().ops,
            flat: Transform::IDENTITY,
            origin: Origin {
                x: Length::Px(0),
                y: Length::Percent(50 * 64),
                z: 0,
            },
            backface_hidden: false,
            perspective: None,
            perspective_origin: Origin::CENTER,
        };
        let m = space.matrix(600 * 64, 350 * 64).unwrap();
        let h = mat4_flatten(&m);
        let project = |x: f64, y: f64| {
            let w = h[6] * x + h[7] * y + h[8];
            (
                (h[0] * x + h[1] * y + h[2]) / w,
                (h[3] * x + h[4] * y + h[5]) / w,
            )
        };
        // By hand, with the sine table: cos 6° = 65177/65536, sin 6° = 6850/65536.
        let (c, s) = (65177.0 / 65536.0, 6850.0 / 65536.0);
        let w = 1.0 - 600.0 * s / 1600.0;
        assert!(close(w, 0.960_803_985_595_703_1));
        let (x0, y0) = project(0.0, 0.0);
        let (x1, y1) = project(0.0, 350.0);
        let (x2, y2) = project(600.0, 0.0);
        let (x3, y3) = project(600.0, 350.0);
        assert!(close(x0, 0.0) && close(y0, 0.0) && close(x1, 0.0) && close(y1, 350.0));
        assert!(close(x2, 600.0 * c / w) && close(x2, 621.056_183_968_650_3));
        assert!(close(y2, -7.139_127_879_969_351) && close(y3, 357.139_127_879_969_35));
        assert!(close(x3, x2));
        // Turned the other way, the right edge recedes and is the shorter one.
        let space = Space3d {
            ops: t3("perspective(1600px) rotateY(6deg)").unwrap().ops,
            ..space
        };
        let h = mat4_flatten(&space.matrix(600 * 64, 350 * 64).unwrap());
        let w = h[6] * 600.0 + h[8];
        assert!(close(w, 1.0 + 600.0 * s / 1600.0));
        assert!(!mat4_back_facing(
            &space.matrix(600 * 64, 350 * 64).unwrap()
        ));
    }

    #[test]
    fn rotations_and_backfaces() {
        let m = |src: &str| ops_matrix(&ops(src), 0, 0);
        // rotateX(90deg) sends +y to +z.
        let r = m("rotateX(90deg)");
        assert!(close(r[5], 0.0) && close(r[9], 1.0) && close(r[6], -1.0));
        // rotate3d about y is rotateY.
        let a = m("rotate3d(0, 2, 0, 40deg)");
        let b = m("rotateY(40deg)");
        assert!(a.iter().zip(b).all(|(x, y)| close(*x, y)));
        assert!(mat4_back_facing(&m("rotateY(180deg)")));
        assert!(mat4_back_facing(&m("perspective(100px) rotateX(120deg)")));
        assert!(!mat4_back_facing(&m("rotateY(80deg)")));
        // A mirror in the plane still faces the viewer (as in Chrome).
        assert!(!mat4_back_facing(&ops_matrix(
            &[Op3::Scale([-ONE, ONE, ONE])],
            0,
            0
        )));
        assert!(close(mat4_det(&m("scale3d(2, 3, 4)")), 24.0));
    }
}
