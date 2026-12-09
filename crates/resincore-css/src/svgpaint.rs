//! SVG paint properties (SVG 2 §13): `fill`, `fill-opacity`, `fill-rule`, `stroke`,
//! `stroke-width`, `stroke-opacity`, `stroke-linecap`, `stroke-linejoin` and
//! `stroke-miterlimit`. All are inherited. HTML boxes ignore them; the page reads them to
//! draw inline `<svg>` content. Their values are kept as items when parsed (`tokens` in
//! `properties.txt`) and computed here.
//!
//! Supported values: paints `none`, a `<color>`, `currentcolor` (kept as a keyword, resolved
//! against the `color` of the element that uses it) and `url(#id)` (a fallback after it is
//! dropped); `stroke-width` as a `<length-percentage>` or a `<number>` (user units = px);
//! opacities as a number or percentage; the keywords of the other properties.

use std::sync::Arc;

use crate::generated::PropId;
use crate::syntax::{self, BlockKind, Item, Token};
use crate::values::{Length, PX, Rgba};

/// A `fill` / `stroke` value.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SvgPaint {
    /// `none`.
    None,
    /// `currentcolor`.
    CurrentColor,
    /// A color.
    Color(Rgba),
    /// `url(#id)`: the id (without `#`) of a paint server.
    Url(Arc<str>),
}

/// `fill-rule`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum FillRule {
    /// `nonzero`.
    #[default]
    NonZero,
    /// `evenodd`.
    EvenOdd,
}

/// `stroke-linecap`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum StrokeLinecap {
    /// `butt`.
    #[default]
    Butt,
    /// `round`.
    Round,
    /// `square`.
    Square,
}

/// `stroke-linejoin`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum StrokeLinejoin {
    /// `miter` (also `miter-clip` and `arcs`).
    #[default]
    Miter,
    /// `round`.
    Round,
    /// `bevel`.
    Bevel,
}

/// The computed SVG paint properties of an element.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SvgStyle {
    /// `fill` (initial: black).
    pub fill: SvgPaint,
    /// `fill-opacity`, 0–255.
    pub fill_opacity: u8,
    /// `fill-rule`.
    pub fill_rule: FillRule,
    /// `stroke` (initial: `none`).
    pub stroke: SvgPaint,
    /// `stroke-width`: 1/64 px, or a percentage (1/64 %) of the viewport diagonal.
    pub stroke_width: Length,
    /// `stroke-opacity`, 0–255.
    pub stroke_opacity: u8,
    /// `stroke-linecap`.
    pub stroke_linecap: StrokeLinecap,
    /// `stroke-linejoin`.
    pub stroke_linejoin: StrokeLinejoin,
    /// `stroke-miterlimit` in [`crate::NUMBER_SCALE`] units (≥ 1.0).
    pub stroke_miterlimit: i32,
}

impl Default for SvgStyle {
    fn default() -> Self {
        SvgStyle {
            fill: SvgPaint::Color(Rgba::BLACK),
            fill_opacity: 255,
            fill_rule: FillRule::NonZero,
            stroke: SvgPaint::None,
            stroke_width: Length::Px(PX),
            stroke_opacity: 255,
            stroke_linecap: StrokeLinecap::Butt,
            stroke_linejoin: StrokeLinejoin::Miter,
            stroke_miterlimit: 4 * crate::NUMBER_SCALE,
        }
    }
}

/// `true` for the SVG paint longhands.
pub(crate) fn is_svg_prop(p: PropId) -> bool {
    use PropId as P;
    matches!(
        p,
        P::Fill
            | P::FillOpacity
            | P::FillRule
            | P::Stroke
            | P::StrokeWidth
            | P::StrokeOpacity
            | P::StrokeLinecap
            | P::StrokeLinejoin
            | P::StrokeMiterlimit
    )
}

/// Copy longhand `p` from `src` to `dst`.
pub(crate) fn copy(dst: &mut SvgStyle, src: &SvgStyle, p: PropId) {
    use PropId as P;
    match p {
        P::Fill => dst.fill = src.fill.clone(),
        P::FillOpacity => dst.fill_opacity = src.fill_opacity,
        P::FillRule => dst.fill_rule = src.fill_rule,
        P::Stroke => dst.stroke = src.stroke.clone(),
        P::StrokeWidth => dst.stroke_width = src.stroke_width,
        P::StrokeOpacity => dst.stroke_opacity = src.stroke_opacity,
        P::StrokeLinecap => dst.stroke_linecap = src.stroke_linecap,
        P::StrokeLinejoin => dst.stroke_linejoin = src.stroke_linejoin,
        P::StrokeMiterlimit => dst.stroke_miterlimit = src.stroke_miterlimit,
        _ => {}
    }
}

/// Parse the value `s..e` of SVG longhand `p` and store it in `dst`; `false` (and `dst`
/// unchanged) if it is invalid. `len` reads a `<length-percentage>` component.
pub(crate) fn apply(
    dst: &mut SvgStyle,
    p: PropId,
    items: &[Item],
    s: usize,
    e: usize,
    len: &dyn Fn(&[Item], usize) -> Option<Length>,
) -> bool {
    use PropId as P;
    let comps: Vec<usize> = syntax::siblings(items, s, e)
        .filter(|&k| !items[k].is_ws())
        .collect();
    let Some(&k) = comps.first() else {
        return false;
    };
    let single = comps.len() == 1;
    let ident = || match items.get(k) {
        Some(Item::Token(Token::Ident(n))) if single => Some(n.to_ascii_lowercase()),
        _ => None,
    };
    match p {
        P::Fill | P::Stroke => {
            let Some(v) = paint(items, &comps) else {
                return false;
            };
            if p == P::Fill {
                dst.fill = v;
            } else {
                dst.stroke = v;
            }
        }
        P::FillOpacity | P::StrokeOpacity => {
            let v = match items.get(k) {
                Some(Item::Token(Token::Number(n))) if single => n.value,
                Some(Item::Token(Token::Percentage(n))) if single => n.value / 100.0,
                _ => return false,
            };
            if !v.is_finite() {
                return false;
            }
            let v = (v.clamp(0.0, 1.0) * 255.0).round() as u8;
            if p == P::FillOpacity {
                dst.fill_opacity = v;
            } else {
                dst.stroke_opacity = v;
            }
        }
        P::FillRule => {
            dst.fill_rule = match ident().as_deref() {
                Some("nonzero") => FillRule::NonZero,
                Some("evenodd") => FillRule::EvenOdd,
                _ => return false,
            }
        }
        P::StrokeLinecap => {
            dst.stroke_linecap = match ident().as_deref() {
                Some("butt") => StrokeLinecap::Butt,
                Some("round") => StrokeLinecap::Round,
                Some("square") => StrokeLinecap::Square,
                _ => return false,
            }
        }
        P::StrokeLinejoin => {
            dst.stroke_linejoin = match ident().as_deref() {
                Some("miter" | "miter-clip" | "arcs") => StrokeLinejoin::Miter,
                Some("round") => StrokeLinejoin::Round,
                Some("bevel") => StrokeLinejoin::Bevel,
                _ => return false,
            }
        }
        P::StrokeMiterlimit => match items.get(k) {
            Some(Item::Token(Token::Number(n))) if single && n.value >= 1.0 => {
                let scale = f64::from(crate::NUMBER_SCALE);
                dst.stroke_miterlimit = (n.value.min(1e6) * scale).round() as i32;
            }
            _ => return false,
        },
        P::StrokeWidth => {
            if !single {
                return false;
            }
            let w = match items.get(k) {
                Some(Item::Token(Token::Number(n))) if n.value.is_finite() => {
                    let v = n.value * f64::from(PX);
                    Length::Px(v.clamp(-1e9, 1e9).round() as i32)
                }
                _ => match len(items, k) {
                    Some(l) => l,
                    None => return false,
                },
            };
            let negative = match w {
                Length::Px(v) | Length::Percent(v) => v < 0,
                Length::Calc(a, b) => a < 0 && b <= 0,
                Length::Auto => true,
            };
            if negative {
                return false;
            }
            dst.stroke_width = w;
        }
        _ => return false,
    }
    true
}

/// A paint: `none`, a color, `currentcolor`, or `url(#id)` optionally followed by a fallback.
fn paint(items: &[Item], comps: &[usize]) -> Option<SvgPaint> {
    let &k = comps.first()?;
    if let Some(id) = url_id(items, k) {
        // A fallback must still be a valid paint.
        if let Some(&f) = comps.get(1) {
            if comps.len() > 2 {
                return None;
            }
            let none = matches!(items.get(f), Some(Item::Token(Token::Ident(n))) if n.eq_ignore_ascii_case("none"));
            if !none {
                crate::color::parse_one(items, f)?;
            }
        }
        return Some(SvgPaint::Url(Arc::from(id)));
    }
    if comps.len() != 1 {
        return None;
    }
    if let Some(Item::Token(Token::Ident(n))) = items.get(k) {
        if n.eq_ignore_ascii_case("none") {
            return Some(SvgPaint::None);
        }
    }
    match crate::color::parse_one(items, k)? {
        crate::color::Color::CurrentColor => Some(SvgPaint::CurrentColor),
        c => c.to_rgba().map(SvgPaint::Color),
    }
}

/// The id of a same-document `url(#id)` at `items[k]`.
fn url_id(items: &[Item], k: usize) -> Option<&str> {
    let raw: &str = match items.get(k)? {
        Item::Token(Token::Url(u)) => u,
        Item::Block {
            kind: BlockKind::Function(name),
            ..
        } if name.eq_ignore_ascii_case("url") => {
            let (s, e) = syntax::block_contents(items, k);
            let mut it = syntax::siblings(items, s, e).filter(|&i| !items[i].is_ws());
            let i = it.next()?;
            if it.next().is_some() {
                return None;
            }
            match items.get(i)? {
                Item::Token(Token::String(v)) => v,
                _ => return None,
            }
        }
        _ => return None,
    };
    raw.trim().strip_prefix('#').filter(|id| !id.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(p: PropId, css: &str) -> Option<SvgStyle> {
        let (items, _) = syntax::tokenize_items(css, usize::MAX, 0);
        let mut s = SvgStyle::default();
        let len = |items: &[Item], k: usize| match items.get(k)? {
            Item::Token(Token::Dimension(n, u)) if &**u == "px" => {
                Some(Length::Px((n.value * 64.0) as i32))
            }
            _ => None,
        };
        apply(&mut s, p, &items, 0, items.len(), &len).then_some(s)
    }

    #[test]
    fn paints() {
        assert_eq!(parse(PropId::Fill, "none").unwrap().fill, SvgPaint::None);
        assert_eq!(
            parse(PropId::Stroke, "currentColor").unwrap().stroke,
            SvgPaint::CurrentColor
        );
        assert_eq!(
            parse(PropId::Fill, "#ff0000").unwrap().fill,
            SvgPaint::Color(Rgba::new(255, 0, 0, 255))
        );
        assert_eq!(
            parse(PropId::Fill, "url(#g) red").unwrap().fill,
            SvgPaint::Url(Arc::from("g"))
        );
        assert!(parse(PropId::Fill, "red blue").is_none());
        assert!(parse(PropId::Fill, "url(other.svg)").is_none());
    }

    #[test]
    fn numbers_and_keywords() {
        assert_eq!(
            parse(PropId::StrokeWidth, "1.5").unwrap().stroke_width,
            Length::Px(96)
        );
        assert_eq!(
            parse(PropId::StrokeWidth, "2px").unwrap().stroke_width,
            Length::Px(128)
        );
        assert!(parse(PropId::StrokeWidth, "-1").is_none());
        assert_eq!(
            parse(PropId::StrokeLinecap, "round")
                .unwrap()
                .stroke_linecap,
            StrokeLinecap::Round
        );
        assert_eq!(
            parse(PropId::StrokeLinejoin, "bevel")
                .unwrap()
                .stroke_linejoin,
            StrokeLinejoin::Bevel
        );
        assert_eq!(
            parse(PropId::FillRule, "evenodd").unwrap().fill_rule,
            FillRule::EvenOdd
        );
        assert_eq!(parse(PropId::FillOpacity, "50%").unwrap().fill_opacity, 128);
        assert!(parse(PropId::StrokeMiterlimit, "0.5").is_none());
    }
}
