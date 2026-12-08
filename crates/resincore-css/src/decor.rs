//! Box decoration values (modern-css design §5): `background-image` gradients, `box-shadow`
//! and `border-*-radius`.
//!
//! Like grid values, these are kept in the sheet as items ([`crate::sheet::Value::Tokens`]) and
//! parsed again when computed, with lengths and colors computed then: the parsers take a
//! length converter ([`LenFn`]) and a color converter ([`ColorFn`]); validation at parse time
//! passes converters that only check the type.
//!
//! Supported: `linear-gradient()`, `radial-gradient()` and their `repeating-` forms with
//! color stops (one or two positions each; transition hints are ignored), several layers
//! (the `background` shorthand's layers too); `url()` layers are kept as nothing (no
//! background images yet). `conic-gradient()` and interpolation color spaces (`in oklab`) are
//! not supported: such a layer draws nothing.

use std::sync::{Arc, OnceLock};

use crate::syntax::{BlockKind, Item, Token, next_sibling};
use crate::values::{Length, Rgba};

/// Most layers, stops and shadows kept (more are ignored).
pub const MAX_LAYERS: usize = 32;
/// Most color stops per gradient.
pub const MAX_STOPS: usize = 64;

/// Converts the item at an index to a `<length-percentage>` (`None` if it is not one).
pub(crate) type LenFn<'a> = &'a dyn Fn(&[Item], usize) -> Option<Length>;
/// Converts the item at an index to a color (`None` if it is not one).
pub(crate) type ColorFn<'a> = &'a dyn Fn(&[Item], usize) -> Option<Rgba>;

/// A color stop: a color and an optional position along the gradient line (or ray).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ColorStop {
    /// The color.
    pub color: Rgba,
    /// Position (`None` = spread evenly between its neighbours).
    pub pos: Option<Length>,
}

/// Direction of a linear gradient.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LinearDir {
    /// An angle in 1/64 degree (0 = towards the top, clockwise).
    Angle(i32),
    /// `to <corner>`: towards the right (else left) and the bottom (else top) corner.
    Corner {
        /// Right corner.
        right: bool,
        /// Bottom corner.
        bottom: bool,
    },
}

/// Size of a radial gradient's ending shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RadialSize {
    /// `closest-side`.
    ClosestSide,
    /// `farthest-side`.
    FarthestSide,
    /// `closest-corner`.
    ClosestCorner,
    /// `farthest-corner` (the default).
    FarthestCorner,
    /// Explicit radii (a circle has the same length twice).
    Radii(Length, Length),
}

/// One gradient image.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Gradient {
    /// `linear-gradient()`.
    Linear {
        /// Direction.
        dir: LinearDir,
        /// Color stops (at least two).
        stops: Arc<[ColorStop]>,
        /// `repeating-linear-gradient()`.
        repeating: bool,
    },
    /// `radial-gradient()`.
    Radial {
        /// `circle` (else ellipse).
        circle: bool,
        /// Size.
        size: RadialSize,
        /// Center (`at <position>`), percentages of the box.
        at: [Length; 2],
        /// Color stops (at least two).
        stops: Arc<[ColorStop]>,
        /// `repeating-radial-gradient()`.
        repeating: bool,
    },
}

/// One `box-shadow`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Shadow {
    /// Horizontal and vertical offset, 1/64 px.
    pub offset: [i32; 2],
    /// Blur radius (≥ 0), 1/64 px.
    pub blur: i32,
    /// Spread distance, 1/64 px.
    pub spread: i32,
    /// Color.
    pub color: Rgba,
    /// `inset`.
    pub inset: bool,
}

/// The decorations of one computed style that paint needs beyond colors and borders.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BoxDecor {
    /// `background-image` layers, top first.
    pub images: Arc<[Option<Gradient>]>,
    /// `box-shadow`, first on top.
    pub shadows: Arc<[Shadow]>,
    /// Corner radii (top-left, top-right, bottom-right, bottom-left), horizontal and vertical.
    pub radii: [[Length; 2]; 4],
}

impl BoxDecor {
    /// The decorations of `cs`, `None` when it has none.
    pub fn of(cs: &crate::ComputedStyle) -> Option<BoxDecor> {
        let zero = |l: &Length| matches!(l, Length::Px(0) | Length::Percent(0));
        let none = cs.background_image.iter().all(Option::is_none)
            && cs.box_shadow.is_empty()
            && cs.border_radius.iter().flatten().all(zero);
        (!none).then(|| BoxDecor {
            images: cs.background_image.clone(),
            shadows: cs.box_shadow.clone(),
            radii: cs.border_radius,
        })
    }
}

/// The empty layer list (`none`).
pub fn no_images() -> Arc<[Option<Gradient>]> {
    static V: OnceLock<Arc<[Option<Gradient>]>> = OnceLock::new();
    V.get_or_init(|| Arc::from(Vec::new())).clone()
}

/// No shadows.
pub fn no_shadows() -> Arc<[Shadow]> {
    static V: OnceLock<Arc<[Shadow]>> = OnceLock::new();
    V.get_or_init(|| Arc::from(Vec::new())).clone()
}

fn is_ws(it: &Item) -> bool {
    it.is_ws()
}

fn is_comma(it: &Item) -> bool {
    matches!(it, Item::Token(Token::Comma))
}

fn ident(items: &[Item], k: usize) -> Option<&str> {
    match items.get(k)? {
        Item::Token(Token::Ident(i)) => Some(i),
        _ => None,
    }
}

fn is_ident(items: &[Item], k: usize, name: &str) -> bool {
    ident(items, k).is_some_and(|i| i.eq_ignore_ascii_case(name))
}

/// Non-whitespace sibling components of `s..e`.
fn comps(items: &[Item], s: usize, e: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let mut k = s;
    let e = e.min(items.len());
    while k < e {
        if !is_ws(&items[k]) {
            out.push(k);
        }
        k = next_sibling(items, k);
    }
    out
}

/// Comma-separated groups of components.
fn groups(items: &[Item], c: &[usize]) -> Vec<Vec<usize>> {
    c.split(|&k| is_comma(&items[k]))
        .map(<[usize]>::to_vec)
        .collect()
}

/// `background-image` or the `background` shorthand: one entry per layer (top first), a
/// gradient or `None` (`none`, `url()` or an unsupported image). With `shorthand`, components
/// other than images are skipped (positions, sizes, repeat, colors); otherwise each layer
/// must be exactly one image or `none`.
pub(crate) fn parse_images(
    items: &[Item],
    s: usize,
    e: usize,
    shorthand: bool,
    len: LenFn<'_>,
    color: ColorFn<'_>,
) -> Option<Vec<Option<Gradient>>> {
    let c = comps(items, s, e);
    if c.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for layer in groups(items, &c) {
        if layer.is_empty() {
            return None;
        }
        let mut image = None;
        let mut found = false;
        for &k in &layer {
            let it = &items[k];
            match it {
                Item::Block {
                    kind: BlockKind::Function(name),
                    ..
                } => {
                    let lower = name.to_ascii_lowercase();
                    let img = match lower.as_str() {
                        "linear-gradient" => Some(linear(items, k, false, len, color)),
                        "repeating-linear-gradient" => Some(linear(items, k, true, len, color)),
                        "radial-gradient" => Some(radial(items, k, false, len, color)),
                        "repeating-radial-gradient" => Some(radial(items, k, true, len, color)),
                        "url"
                        | "conic-gradient"
                        | "repeating-conic-gradient"
                        | "image-set"
                        | "-webkit-image-set"
                        | "cross-fade"
                        | "image" => Some(None),
                        _ => None,
                    };
                    match img {
                        Some(g) if !found => {
                            // An unparsable linear or radial gradient makes the value invalid.
                            if g.is_none() && lower.ends_with("ar-gradient")
                                || g.is_none() && lower.ends_with("al-gradient")
                            {
                                return None;
                            }
                            image = g;
                            found = true;
                        }
                        Some(_) => return None,
                        None if shorthand => {}
                        None => return None,
                    }
                }
                Item::Token(Token::Url(_)) if !found => found = true,
                _ if is_ident(items, k, "none") && !found => found = true,
                _ if shorthand => {}
                _ => return None,
            }
        }
        if !found && !shorthand {
            return None;
        }
        if out.len() < MAX_LAYERS {
            out.push(image);
        }
    }
    Some(out)
}

/// Color stops from the comma groups `groups` (each `<color> <pos>? <pos>?` or a hint).
fn stops(
    items: &[Item],
    groups: &[Vec<usize>],
    len: LenFn<'_>,
    color: ColorFn<'_>,
) -> Option<Arc<[ColorStop]>> {
    let mut out = Vec::new();
    let mut colors = 0;
    for g in groups {
        let mut col = None;
        let mut pos = Vec::new();
        for &k in g {
            if let Some(l) = len(items, k) {
                if pos.len() >= 2 {
                    return None;
                }
                pos.push(l);
            } else if col.is_none() {
                col = Some(color(items, k)?);
            } else {
                return None;
            }
        }
        match col {
            Some(c) => {
                colors += 1;
                if pos.is_empty() {
                    out.push(ColorStop {
                        color: c,
                        pos: None,
                    });
                }
                for p in pos {
                    out.push(ColorStop {
                        color: c,
                        pos: Some(p),
                    });
                }
            }
            // A transition hint: a single position between two color stops (ignored).
            None if pos.len() == 1 && colors > 0 => {}
            None => return None,
        }
        if out.len() > MAX_STOPS {
            out.truncate(MAX_STOPS);
        }
    }
    if colors < 2 && out.len() < 2 {
        return None;
    }
    Some(Arc::from(out))
}

/// `linear-gradient([<angle> | to <side-or-corner>]? , <color-stop-list>)`.
fn linear(
    items: &[Item],
    k: usize,
    repeating: bool,
    len: LenFn<'_>,
    color: ColorFn<'_>,
) -> Option<Gradient> {
    let (s, e) = crate::syntax::block_contents(items, k);
    let c = comps(items, s, e);
    let mut g = groups(items, &c);
    let mut dir = LinearDir::Angle(180 * 64);
    if let Some(first) = g.first() {
        if let Some(d) = direction(items, first) {
            dir = d;
            g.remove(0);
        } else if first.iter().any(|&x| is_ident(items, x, "in")) {
            // A color interpolation method alone (`in oklab`): unsupported.
            return None;
        }
    }
    Some(Gradient::Linear {
        dir,
        stops: stops(items, &g, len, color)?,
        repeating,
    })
}

pub(crate) fn angle(items: &[Item], k: usize) -> Option<i32> {
    match items.get(k)? {
        Item::Token(Token::Dimension(n, u)) => {
            let f = match u.to_ascii_lowercase().as_str() {
                "deg" => 1.0,
                "grad" => 0.9,
                "rad" => 180.0 / std::f64::consts::PI,
                "turn" => 360.0,
                _ => return None,
            };
            let v = (n.value * f).rem_euclid(360.0);
            v.is_finite().then(|| (v * 64.0).round() as i32)
        }
        Item::Token(Token::Number(n)) if n.value == 0.0 => Some(0),
        _ => None,
    }
}

fn direction(items: &[Item], g: &[usize]) -> Option<LinearDir> {
    if let [k] = g {
        return angle(items, *k).map(LinearDir::Angle);
    }
    if g.first().is_none_or(|&k| !is_ident(items, k, "to")) || g.len() > 3 {
        return None;
    }
    let (mut h, mut v) = (None, None);
    for &k in &g[1..] {
        match ident(items, k)?.to_ascii_lowercase().as_str() {
            "left" if h.is_none() => h = Some(false),
            "right" if h.is_none() => h = Some(true),
            "top" if v.is_none() => v = Some(false),
            "bottom" if v.is_none() => v = Some(true),
            _ => return None,
        }
    }
    Some(match (h, v) {
        (Some(r), Some(b)) => LinearDir::Corner {
            right: r,
            bottom: b,
        },
        (Some(true), None) => LinearDir::Angle(90 * 64),
        (Some(false), None) => LinearDir::Angle(270 * 64),
        (None, Some(true)) => LinearDir::Angle(180 * 64),
        (None, Some(false)) => LinearDir::Angle(0),
        (None, None) => return None,
    })
}

/// `radial-gradient([<shape> || <size>]? [at <position>]? , <color-stop-list>)`.
fn radial(
    items: &[Item],
    k: usize,
    repeating: bool,
    len: LenFn<'_>,
    color: ColorFn<'_>,
) -> Option<Gradient> {
    let (s, e) = crate::syntax::block_contents(items, k);
    let c = comps(items, s, e);
    let mut g = groups(items, &c);
    let mut circle = None;
    let mut size = None;
    let mut at = [Length::Percent(50 * 64), Length::Percent(50 * 64)];
    let first_is_prelude = g.first().is_some_and(|f| {
        f.iter().any(|&x| {
            ident(items, x).is_some_and(|i| {
                matches!(
                    i.to_ascii_lowercase().as_str(),
                    "circle"
                        | "ellipse"
                        | "at"
                        | "closest-side"
                        | "farthest-side"
                        | "closest-corner"
                        | "farthest-corner"
                )
            })
        }) || (f.len() == 2 && f.iter().all(|&x| len(items, x).is_some()))
    });
    if first_is_prelude {
        let pre = g.remove(0);
        let at_k = pre.iter().position(|&x| is_ident(items, x, "at"));
        let (shape, pos) = match at_k {
            Some(i) => (&pre[..i], &pre[i + 1..]),
            None => (&pre[..], &[][..]),
        };
        let mut lens = Vec::new();
        for &x in shape {
            match ident(items, x).map(str::to_ascii_lowercase).as_deref() {
                Some("circle") if circle.is_none() => circle = Some(true),
                Some("ellipse") if circle.is_none() => circle = Some(false),
                Some("closest-side") if size.is_none() => size = Some(RadialSize::ClosestSide),
                Some("farthest-side") if size.is_none() => size = Some(RadialSize::FarthestSide),
                Some("closest-corner") if size.is_none() => size = Some(RadialSize::ClosestCorner),
                Some("farthest-corner") if size.is_none() => {
                    size = Some(RadialSize::FarthestCorner)
                }
                Some(_) => return None,
                None => lens.push(len(items, x)?),
            }
        }
        match lens[..] {
            [] => {}
            [r] if size.is_none() && circle != Some(false) => {
                if matches!(r, Length::Percent(_)) {
                    return None;
                }
                circle = Some(true);
                size = Some(RadialSize::Radii(r, r));
            }
            [a, b] if size.is_none() && circle != Some(true) => {
                circle = Some(false);
                size = Some(RadialSize::Radii(a, b));
            }
            _ => return None,
        }
        if at_k.is_some() {
            at = position(items, pos, len)?;
        }
    }
    Some(Gradient::Radial {
        circle: circle.unwrap_or(false),
        size: size.unwrap_or(RadialSize::FarthestCorner),
        at,
        stops: stops(items, &g, len, color)?,
        repeating,
    })
}

/// A `<position>` of one or two values (keywords, lengths, percentages).
fn position(items: &[Item], c: &[usize], len: LenFn<'_>) -> Option<[Length; 2]> {
    let kw = |k: usize| -> Option<(Option<bool>, Length)> {
        // (Some(true) = horizontal only, Some(false) = vertical only, None = either)
        Some(match ident(items, k)?.to_ascii_lowercase().as_str() {
            "left" => (Some(true), Length::Percent(0)),
            "right" => (Some(true), Length::Percent(100 * 64)),
            "top" => (Some(false), Length::Percent(0)),
            "bottom" => (Some(false), Length::Percent(100 * 64)),
            "center" => (None, Length::Percent(50 * 64)),
            _ => return None,
        })
    };
    let center = Length::Percent(50 * 64);
    match c {
        [a] => {
            if let Some((axis, v)) = kw(*a) {
                return Some(if axis == Some(false) {
                    [center, v]
                } else {
                    [v, center]
                });
            }
            Some([len(items, *a)?, center])
        }
        [a, b] => {
            let va = kw(*a)
                .map(Ok)
                .unwrap_or_else(|| len(items, *a).map(|l| (None, l)).ok_or(()));
            let vb = kw(*b)
                .map(Ok)
                .unwrap_or_else(|| len(items, *b).map(|l| (None, l)).ok_or(()));
            let ((xa, la), (xb, lb)) = (va.ok()?, vb.ok()?);
            if xa == Some(false) || xb == Some(true) {
                // `top left`: swapped keywords.
                if xa == Some(true) || xb == Some(false) {
                    return None;
                }
                return Some([lb, la]);
            }
            Some([la, lb])
        }
        _ => None,
    }
}

/// `box-shadow`: `none` or a list of `inset? <length>{2,4} <color>?`. `current` is the color
/// used when none is given.
pub(crate) fn parse_shadows(
    items: &[Item],
    s: usize,
    e: usize,
    len: LenFn<'_>,
    color: ColorFn<'_>,
    current: Rgba,
) -> Option<Vec<Shadow>> {
    let c = comps(items, s, e);
    if let [k] = c[..] {
        if is_ident(items, k, "none") {
            return Some(Vec::new());
        }
    }
    let mut out = Vec::new();
    for g in groups(items, &c) {
        let mut inset = false;
        let mut col = None;
        let mut lens = Vec::new();
        let mut lens_done = false;
        for &k in &g {
            if is_ident(items, k, "inset") && !inset {
                inset = true;
                if !lens.is_empty() {
                    lens_done = true;
                }
                continue;
            }
            if let Some(l) = len(items, k) {
                if lens_done || lens.len() >= 4 {
                    return None;
                }
                lens.push(l);
                continue;
            }
            if col.is_some() {
                return None;
            }
            col = Some(color(items, k)?);
            if !lens.is_empty() {
                lens_done = true;
            }
        }
        if lens.len() < 2 {
            return None;
        }
        let px = |l: &Length| match l {
            Length::Px(v) => Some(*v),
            _ => None,
        };
        let blur = lens.get(2).map_or(Some(0), px)?;
        if blur < 0 {
            return None;
        }
        if out.len() < MAX_LAYERS {
            out.push(Shadow {
                offset: [px(&lens[0])?, px(&lens[1])?],
                blur,
                spread: lens.get(3).map_or(Some(0), px)?,
                color: col.unwrap_or(current),
                inset,
            });
        }
    }
    Some(out)
}

/// One `border-*-radius` longhand: one or two non-negative `<length-percentage>`s.
pub(crate) fn parse_radius(
    items: &[Item],
    s: usize,
    e: usize,
    len: LenFn<'_>,
) -> Option<[Length; 2]> {
    let c = comps(items, s, e);
    let ok = |l: Length| match l {
        Length::Px(v) | Length::Percent(v) => v >= 0,
        Length::Calc(..) => true,
        Length::Auto => false,
    };
    match c[..] {
        [a] => {
            let l = len(items, a).filter(|&l| ok(l))?;
            Some([l, l])
        }
        [a, b] => Some([
            len(items, a).filter(|&l| ok(l))?,
            len(items, b).filter(|&l| ok(l))?,
        ]),
        _ => None,
    }
}

/// The `border-radius` shorthand: `[h]{1,4} [/ [v]{1,4}]?` as the component ranges of the
/// four corners (top-left, top-right, bottom-right, bottom-left), each `(h, v)` item index.
pub(crate) fn radius_shorthand(items: &[Item], s: usize, e: usize) -> Option<[(usize, usize); 4]> {
    let c = comps(items, s, e);
    let mut parts = c.split(|&k| matches!(items[k], Item::Token(Token::Delim('/'))));
    let h = parts.next()?.to_vec();
    let v = parts
        .next()
        .map(<[usize]>::to_vec)
        .unwrap_or_else(|| h.clone());
    if parts.next().is_some() || h.is_empty() || h.len() > 4 || v.is_empty() || v.len() > 4 {
        return None;
    }
    let four = |l: &[usize]| -> [usize; 4] {
        match l.len() {
            1 => [l[0]; 4],
            2 => [l[0], l[1], l[0], l[1]],
            3 => [l[0], l[1], l[2], l[1]],
            _ => [l[0], l[1], l[2], l[3]],
        }
    };
    let (h, v) = (four(&h), four(&v));
    Some([(h[0], v[0]), (h[1], v[1]), (h[2], v[2]), (h[3], v[3])])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::tokenize_items;

    fn len(items: &[Item], k: usize) -> Option<Length> {
        match items.get(k)? {
            Item::Token(Token::Dimension(n, u)) if &**u == "px" => {
                Some(Length::Px((n.value * 64.0) as i32))
            }
            Item::Token(Token::Percentage(n)) => Some(Length::Percent((n.value * 64.0) as i32)),
            Item::Token(Token::Number(n)) if n.value == 0.0 => Some(Length::Px(0)),
            _ => None,
        }
    }

    fn color(items: &[Item], k: usize) -> Option<Rgba> {
        crate::color::parse_one(items, k)?.to_rgba()
    }

    fn images(src: &str, shorthand: bool) -> Option<Vec<Option<Gradient>>> {
        let (items, _) = tokenize_items(src, 4096, 16);
        parse_images(&items, 0, items.len(), shorthand, &len, &color)
    }

    #[test]
    fn linear_gradients() {
        let g = images("linear-gradient(130deg,#2ef2ff12,#6b2bff33)", false).unwrap();
        let Some(Gradient::Linear {
            dir,
            stops,
            repeating,
        }) = &g[0]
        else {
            panic!("{g:?}")
        };
        assert_eq!(*dir, LinearDir::Angle(130 * 64));
        assert_eq!(stops.len(), 2);
        assert!(!repeating);
        let g = images(
            "linear-gradient(to right bottom, red, blue 50%, lime)",
            false,
        )
        .unwrap();
        let Some(Gradient::Linear { dir, stops, .. }) = &g[0] else {
            panic!()
        };
        assert_eq!(
            *dir,
            LinearDir::Corner {
                right: true,
                bottom: true
            }
        );
        assert_eq!(stops[1].pos, Some(Length::Percent(50 * 64)));
        // Two-position stops and a hint.
        let g = images(
            "repeating-linear-gradient(112deg,#2ef2ff0d 0 1px,#0000 1px 26px)",
            false,
        )
        .unwrap();
        let Some(Gradient::Linear {
            stops, repeating, ..
        }) = &g[0]
        else {
            panic!()
        };
        assert!(*repeating);
        assert_eq!(stops.len(), 4);
        assert!(images("linear-gradient(red, 30%, blue)", false).is_some());
        assert!(images("linear-gradient(red)", false).is_none());
        assert!(images("linear-gradient(to middle, red, blue)", false).is_none());
    }

    #[test]
    fn radial_gradients_and_layers() {
        let g = images(
            "radial-gradient(70% 90% at 16%,#2ef2ff33,#0000 70%),repeating-linear-gradient(112deg,#2ef2ff0d 0 1px,#0000 1px 26px),#07051c",
            true,
        )
        .unwrap();
        assert_eq!(g.len(), 3);
        let Some(Gradient::Radial {
            circle, size, at, ..
        }) = &g[0]
        else {
            panic!("{g:?}")
        };
        assert!(!circle);
        assert_eq!(
            *size,
            RadialSize::Radii(Length::Percent(70 * 64), Length::Percent(90 * 64))
        );
        assert_eq!(at, &[Length::Percent(16 * 64), Length::Percent(50 * 64)]);
        assert!(g[2].is_none());
        let g = images(
            "radial-gradient(circle at 50% 46%, red, transparent 68%)",
            false,
        )
        .unwrap();
        let Some(Gradient::Radial { circle, at, .. }) = &g[0] else {
            panic!()
        };
        assert!(*circle);
        assert_eq!(at[1], Length::Percent(46 * 64));
        let g = images("radial-gradient(ellipse at 0 0, red, blue)", false).unwrap();
        assert!(matches!(
            &g[0],
            Some(Gradient::Radial {
                at: [Length::Px(0), Length::Px(0)],
                ..
            })
        ));
        assert!(
            images("url(a.png), none", false)
                .unwrap()
                .iter()
                .all(Option::is_none)
        );
        assert!(images("red", false).is_none());
    }

    #[test]
    fn shadows_and_radii() {
        let (items, _) = tokenize_items(
            "0 0 24px #2ef2ff55, inset 0 1px 0 rgb(255 255 255 / 10%)",
            4096,
            16,
        );
        let s = parse_shadows(
            &items,
            0,
            items.len(),
            &len,
            &color,
            Rgba::new(0, 0, 0, 255),
        )
        .unwrap();
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].blur, 24 * 64);
        assert!(s[1].inset);
        let (items, _) = tokenize_items("1px", 64, 16);
        assert!(parse_shadows(&items, 0, items.len(), &len, &color, Rgba::TRANSPARENT).is_none());
        let (items, _) = tokenize_items("10px 5% / 2px", 64, 16);
        let c = radius_shorthand(&items, 0, items.len()).unwrap();
        assert_eq!(
            parse_radius(&items, c[1].0, c[1].0 + 1, &len),
            Some([Length::Percent(5 * 64); 2])
        );
        let (items, _) = tokenize_items("-1px", 64, 16);
        assert!(parse_radius(&items, 0, items.len(), &len).is_none());
    }
}
