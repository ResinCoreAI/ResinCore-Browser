//! `<color>` parsing (CSS Color 4 sRGB forms): named colors, `transparent`, `currentcolor`,
//! hex, `rgb()`/`rgba()`, `hsl()`/`hsla()` and `hwb()`, in legacy (comma) and modern (space,
//! `/ alpha`, `none`) syntax.
//!
//! `color-mix()` (CSS Color 5 §2) mixes in `srgb`, `srgb-linear` or `oklab`; the other
//! interpolation spaces mix in `oklab` (modern-css design §5; hue interpolation is not done).
//! A mix with `currentcolor` does not parse.
//!
//! Non-sRGB color spaces (`lab()`, `lch()`, `oklab()`, `oklch()`, `color()`) are outside the
//! phase-2 property set and do not parse (the declaration is dropped).

use crate::generated::NAMED_COLORS;
use crate::syntax::{self, BlockKind, Item, Token};
use crate::values::{Rgba, lower_into};

/// A parsed color before quantization.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Color {
    /// `currentcolor`.
    CurrentColor,
    /// sRGB channels in 0–255 (not rounded) and alpha in 0–1.
    Rgba {
        /// Red, 0–255.
        r: f64,
        /// Green, 0–255.
        g: f64,
        /// Blue, 0–255.
        b: f64,
        /// Alpha, 0–1.
        a: f64,
    },
}

impl Color {
    /// The 8-bit color (`None` for `currentcolor`).
    pub fn to_rgba(self) -> Option<Rgba> {
        match self {
            Color::CurrentColor => None,
            Color::Rgba { r, g, b, a } => {
                let q = |v: f64| {
                    if v.is_nan() {
                        0
                    } else {
                        v.round().clamp(0.0, 255.0) as u8
                    }
                };
                Some(Rgba::new(q(r), q(g), q(b), q(a * 255.0)))
            }
        }
    }
}

/// Parse a color from text (one component value, whitespace and comments allowed around it).
pub fn parse_color(css: &str) -> Option<Color> {
    let (items, _) = syntax::tokenize_items(css, 1 << 16, 16);
    parse_color_items(&items, 0, items.len())
}

/// Parse a color from the sibling range `start..end` (exactly one non-whitespace component).
pub(crate) fn parse_color_items(items: &[Item], start: usize, end: usize) -> Option<Color> {
    let mut it = syntax::siblings(items, start, end).filter(|&k| !items[k].is_ws());
    let i = it.next()?;
    if it.next().is_some() {
        return None;
    }
    parse_one(items, i)
}

/// Parse the single component value at `i`.
pub(crate) fn parse_one(items: &[Item], i: usize) -> Option<Color> {
    match items.get(i)? {
        Item::Token(Token::Ident(name)) => named(name),
        Item::Token(Token::Hash(h, _)) => hex(h),
        Item::Block {
            kind: BlockKind::Function(name),
            ..
        } => {
            let (s, e) = syntax::block_contents(items, i);
            let mut buf = [0u8; 16];
            match lower_into(name, &mut buf)? {
                "color-mix" => mix(items, s, e),
                "rgb" | "rgba" => rgb(items, s, e),
                "hsl" | "hsla" => hsl(items, s, e),
                "hwb" => hwb(items, s, e),
                _ => None,
            }
        }
        _ => None,
    }
}

/// A named color, `transparent` or `currentcolor` (ASCII case-insensitive).
pub(crate) fn named(name: &str) -> Option<Color> {
    let mut buf = [0u8; 24];
    let lower = lower_into(name, &mut buf)?;
    match lower {
        "transparent" => Some(Color::Rgba {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        }),
        "currentcolor" => Some(Color::CurrentColor),
        _ => {
            let i = NAMED_COLORS
                .binary_search_by(|(n, _)| n.as_bytes().cmp(lower.as_bytes()))
                .ok()?;
            let c = NAMED_COLORS.get(i)?.1;
            Some(Color::Rgba {
                r: c.r as f64,
                g: c.g as f64,
                b: c.b as f64,
                a: 1.0,
            })
        }
    }
}

fn hex(h: &str) -> Option<Color> {
    let mut d = [0u8; 8];
    let b = h.as_bytes();
    if !matches!(b.len(), 3 | 4 | 6 | 8) {
        return None;
    }
    for (o, c) in d.iter_mut().zip(b) {
        *o = (*c as char).to_digit(16)? as u8;
    }
    let (r, g, bl, a) = match b.len() {
        3 => (d[0] * 17, d[1] * 17, d[2] * 17, 255),
        4 => (d[0] * 17, d[1] * 17, d[2] * 17, d[3] * 17),
        6 => (d[0] * 16 + d[1], d[2] * 16 + d[3], d[4] * 16 + d[5], 255),
        _ => (
            d[0] * 16 + d[1],
            d[2] * 16 + d[3],
            d[4] * 16 + d[5],
            d[6] * 16 + d[7],
        ),
    };
    Some(Color::Rgba {
        r: r as f64,
        g: g as f64,
        b: bl as f64,
        a: a as f64 / 255.0,
    })
}

/// One argument of a color function.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Arg {
    Number(f64),
    Percent(f64),
    /// An angle in degrees.
    Angle(f64),
    None,
}

/// Split function arguments into components. Returns (components, legacy-comma-syntax,
/// alpha) or `None` when the shape is wrong.
fn args(items: &[Item], s: usize, e: usize) -> Option<(Vec<Arg>, bool, Option<Arg>)> {
    let toks: Vec<usize> = syntax::siblings(items, s, e)
        .filter(|&k| !items[k].is_ws())
        .collect();
    let is = |k: usize, t: &Token| matches!(&items[k], Item::Token(x) if x == t);
    let arg = |k: usize| -> Option<Arg> {
        Some(match &items[k] {
            Item::Token(Token::Number(n)) => Arg::Number(n.value),
            Item::Token(Token::Percentage(n)) => Arg::Percent(n.value),
            Item::Token(Token::Dimension(n, u)) => {
                let mut buf = [0u8; 4];
                let f = match lower_into(u, &mut buf)? {
                    "deg" => 1.0,
                    "grad" => 0.9,
                    "rad" => 180.0 / std::f64::consts::PI,
                    "turn" => 360.0,
                    _ => return None,
                };
                Arg::Angle(n.value * f)
            }
            Item::Token(Token::Ident(i)) if i.eq_ignore_ascii_case("none") => Arg::None,
            _ => return None,
        })
    };
    if toks.iter().any(|&k| is(k, &Token::Comma)) {
        // Legacy: v , v , v [, v]
        if toks.len() % 2 == 0 {
            return None;
        }
        let mut comps = Vec::new();
        for (n, &k) in toks.iter().enumerate() {
            if n % 2 == 1 {
                if !is(k, &Token::Comma) {
                    return None;
                }
            } else {
                comps.push(arg(k)?);
            }
        }
        if !(comps.len() == 3 || comps.len() == 4) || comps.contains(&Arg::None) {
            return None;
        }
        let alpha = if comps.len() == 4 { comps.pop() } else { None };
        return Some((comps, true, alpha));
    }
    // Modern: v v v [/ v]
    let mut comps = Vec::new();
    let mut alpha = None;
    let mut slash = false;
    for &k in &toks {
        if is(k, &Token::Delim('/')) {
            if slash || comps.len() != 3 {
                return None;
            }
            slash = true;
            continue;
        }
        let a = arg(k)?;
        if slash {
            if alpha.is_some() {
                return None;
            }
            alpha = Some(a);
        } else {
            comps.push(a);
        }
    }
    if comps.len() != 3 || (slash && alpha.is_none()) {
        return None;
    }
    Some((comps, false, alpha))
}

fn alpha_value(a: Option<Arg>) -> Option<f64> {
    Some(
        match a {
            None => 1.0,
            Some(Arg::Number(v)) => v,
            Some(Arg::Percent(p)) => p / 100.0,
            Some(Arg::None) => 0.0,
            Some(Arg::Angle(_)) => return None,
        }
        .clamp(0.0, 1.0),
    )
}

fn rgb(items: &[Item], s: usize, e: usize) -> Option<Color> {
    let (c, legacy, alpha) = args(items, s, e)?;
    if legacy {
        let all_num = c.iter().all(|a| matches!(a, Arg::Number(_)));
        let all_pct = c.iter().all(|a| matches!(a, Arg::Percent(_)));
        if !all_num && !all_pct {
            return None;
        }
    }
    let ch = |a: Arg| -> Option<f64> {
        Some(
            match a {
                Arg::Number(v) => v,
                Arg::Percent(p) => p * 2.55,
                Arg::None => 0.0,
                Arg::Angle(_) => return None,
            }
            .clamp(0.0, 255.0),
        )
    };
    Some(Color::Rgba {
        r: ch(c[0])?,
        g: ch(c[1])?,
        b: ch(c[2])?,
        a: alpha_value(alpha)?,
    })
}

fn hue(a: Arg) -> Option<f64> {
    Some(match a {
        Arg::Number(v) | Arg::Angle(v) => v,
        Arg::None => 0.0,
        Arg::Percent(_) => return None,
    })
}

/// sRGB channels (0–1) from HSL (hue in degrees, s and l in 0–1).
fn hsl_to_rgb(h: f64, s: f64, l: f64) -> (f64, f64, f64) {
    let h = h.rem_euclid(360.0);
    let f = |n: f64| {
        let k = (n + h / 30.0).rem_euclid(12.0);
        let a = s * l.min(1.0 - l);
        l - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    };
    (f(0.0), f(8.0), f(4.0))
}

fn hsl(items: &[Item], s: usize, e: usize) -> Option<Color> {
    let (c, legacy, alpha) = args(items, s, e)?;
    let h = hue(c[0])?;
    if !h.is_finite() {
        return None;
    }
    let pct = |a: Arg| -> Option<f64> {
        match a {
            Arg::Percent(p) => Some(p),
            Arg::Number(v) if !legacy => Some(v),
            Arg::None if !legacy => Some(0.0),
            _ => None,
        }
    };
    let sat = (pct(c[1])? / 100.0).clamp(0.0, 1.0);
    let light = (pct(c[2])? / 100.0).clamp(0.0, 1.0);
    let (r, g, b) = hsl_to_rgb(h, sat, light);
    Some(Color::Rgba {
        r: r * 255.0,
        g: g * 255.0,
        b: b * 255.0,
        a: alpha_value(alpha)?,
    })
}

fn hwb(items: &[Item], s: usize, e: usize) -> Option<Color> {
    let (c, legacy, alpha) = args(items, s, e)?;
    if legacy {
        return None;
    }
    let h = hue(c[0])?;
    if !h.is_finite() {
        return None;
    }
    let pct = |a: Arg| -> Option<f64> {
        match a {
            Arg::Percent(p) | Arg::Number(p) => Some(p),
            Arg::None => Some(0.0),
            Arg::Angle(_) => None,
        }
    };
    let w = (pct(c[1])? / 100.0).clamp(0.0, 1.0);
    let bl = (pct(c[2])? / 100.0).clamp(0.0, 1.0);
    if w + bl >= 1.0 {
        let gray = w / (w + bl);
        return Some(Color::Rgba {
            r: gray * 255.0,
            g: gray * 255.0,
            b: gray * 255.0,
            a: alpha_value(alpha)?,
        });
    }
    let (r, g, b) = hsl_to_rgb(h, 1.0, 0.5);
    let k = 1.0 - w - bl;
    let m = |v: f64| (v * k + w) * 255.0;
    Some(Color::Rgba {
        r: m(r),
        g: m(g),
        b: m(b),
        a: alpha_value(alpha)?,
    })
}

/// Interpolation spaces of `color-mix()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MixSpace {
    Srgb,
    Linear,
    Oklab,
}

/// `color-mix(in <space>, <color> <percentage>?, <color> <percentage>?)`.
fn mix(items: &[Item], s: usize, e: usize) -> Option<Color> {
    let toks: Vec<usize> = syntax::siblings(items, s, e)
        .filter(|&k| !items[k].is_ws())
        .collect();
    let mut parts = toks.split(|&k| matches!(items[k], Item::Token(Token::Comma)));
    let head = parts.next()?;
    let ident = |k: usize| match &items[k] {
        Item::Token(Token::Ident(i)) => Some(i.to_ascii_lowercase()),
        _ => None,
    };
    if head.len() < 2 || ident(head[0])? != "in" {
        return None;
    }
    let space = match ident(head[1])?.as_str() {
        "srgb" => MixSpace::Srgb,
        "srgb-linear" => MixSpace::Linear,
        "oklab" | "oklch" | "lab" | "lch" | "xyz" | "xyz-d50" | "xyz-d65" | "hsl" | "hwb"
        | "display-p3" | "a98-rgb" | "prophoto-rgb" | "rec2020" => MixSpace::Oklab,
        _ => return None,
    };
    // A hue interpolation method (`shorter hue` …) may follow polar spaces.
    match head.len() {
        2 => {}
        4 if ident(head[3]).as_deref() == Some("hue")
            && matches!(
                ident(head[2]).as_deref(),
                Some("shorter" | "longer" | "increasing" | "decreasing")
            ) => {}
        _ => return None,
    }
    let mut colors = Vec::new();
    for part in parts {
        let mut color = None;
        let mut pct = None;
        for &k in part {
            match &items[k] {
                Item::Token(Token::Percentage(n)) if pct.is_none() => {
                    if !(0.0..=100.0).contains(&n.value) {
                        return None;
                    }
                    pct = Some(n.value);
                }
                _ if color.is_none() => color = Some(parse_one(items, k)?),
                _ => return None,
            }
        }
        colors.push((color?, pct));
    }
    let [(c1, p1), (c2, p2)] = colors[..] else {
        return None;
    };
    let (p1, p2) = match (p1, p2) {
        (None, None) => (50.0, 50.0),
        (Some(a), None) => (a, 100.0 - a),
        (None, Some(b)) => (100.0 - b, b),
        (Some(a), Some(b)) => (a, b),
    };
    let sum = p1 + p2;
    if sum <= 0.0 {
        return None;
    }
    let (
        Color::Rgba {
            r: r1,
            g: g1,
            b: b1,
            a: a1,
        },
        Color::Rgba {
            r: r2,
            g: g2,
            b: b2,
            a: a2,
        },
    ) = (c1, c2)
    else {
        return None;
    };
    let t = p2 / sum;
    let to = |r: f64, g: f64, b: f64| -> [f64; 3] {
        let (r, g, b) = (r / 255.0, g / 255.0, b / 255.0);
        match space {
            MixSpace::Srgb => [r, g, b],
            MixSpace::Linear => [linear(r), linear(g), linear(b)],
            MixSpace::Oklab => oklab([linear(r), linear(g), linear(b)]),
        }
    };
    let from = |c: [f64; 3]| -> [f64; 3] {
        let l = match space {
            MixSpace::Srgb => return c.map(|v| v * 255.0),
            MixSpace::Linear => c,
            MixSpace::Oklab => oklab_inv(c),
        };
        l.map(|v| gamma(v) * 255.0)
    };
    let (x1, x2) = (to(r1, g1, b1), to(r2, g2, b2));
    // Premultiplied interpolation (CSS Color 4 §12.3).
    let a = a1 * (1.0 - t) + a2 * t;
    let mut out = [0.0f64; 3];
    for i in 0..3 {
        let v = x1[i] * a1 * (1.0 - t) + x2[i] * a2 * t;
        out[i] = if a > 0.0 { v / a } else { 0.0 };
    }
    let [r, g, b] = from(out);
    let scale = if sum < 100.0 { sum / 100.0 } else { 1.0 };
    let ok = |v: f64| {
        if v.is_finite() {
            v.clamp(0.0, 255.0)
        } else {
            0.0
        }
    };
    Some(Color::Rgba {
        r: ok(r),
        g: ok(g),
        b: ok(b),
        a: (a * scale).clamp(0.0, 1.0),
    })
}

fn linear(v: f64) -> f64 {
    if v.abs() <= 0.04045 {
        v / 12.92
    } else {
        v.signum() * ((v.abs() + 0.055) / 1.055).powf(2.4)
    }
}

fn gamma(v: f64) -> f64 {
    if v.abs() <= 0.003_130_8 {
        v * 12.92
    } else {
        v.signum() * (1.055 * v.abs().powf(1.0 / 2.4) - 0.055)
    }
}

/// Linear sRGB to OKLab.
fn oklab([r, g, b]: [f64; 3]) -> [f64; 3] {
    let l = 0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b;
    let m = 0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b;
    let s = 0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b;
    let (l, m, s) = (l.cbrt(), m.cbrt(), s.cbrt());
    [
        0.210_454_255_3 * l + 0.793_617_785 * m - 0.004_072_046_8 * s,
        1.977_998_495_1 * l - 2.428_592_205 * m + 0.450_593_709_9 * s,
        0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766 * s,
    ]
}

/// OKLab to linear sRGB.
fn oklab_inv([l, a, b]: [f64; 3]) -> [f64; 3] {
    let l_ = l + 0.396_337_777_4 * a + 0.215_803_757_3 * b;
    let m_ = l - 0.105_561_345_8 * a - 0.063_854_172_8 * b;
    let s_ = l - 0.089_484_177_5 * a - 1.291_485_548 * b;
    let (l, m, s) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
    [
        4.076_741_662_1 * l - 3.307_711_591_3 * m + 0.230_969_929_2 * s,
        -1.268_438_004_6 * l + 2.609_757_401_1 * m - 0.341_319_396_5 * s,
        -0.004_196_086_3 * l - 0.703_418_614_7 * m + 1.707_614_701 * s,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgba(s: &str) -> Option<Rgba> {
        parse_color(s).and_then(Color::to_rgba)
    }

    #[test]
    fn forms() {
        assert_eq!(rgba("red"), Some(Rgba::new(255, 0, 0, 255)));
        assert_eq!(rgba("#0f08"), Some(Rgba::new(0, 255, 0, 136)));
        assert_eq!(rgba("rgb(10, 20, 30)"), Some(Rgba::new(10, 20, 30, 255)));
        assert_eq!(
            rgba("rgb(10 20 30 / 50%)"),
            Some(Rgba::new(10, 20, 30, 128))
        );
        assert_eq!(
            rgba("rgba(100%, 0%, 0%, 0.5)"),
            Some(Rgba::new(255, 0, 0, 128))
        );
        assert_eq!(rgba("rgb(10, 20%, 30)"), None);
        assert_eq!(rgba("hsl(120, 100%, 50%)"), Some(Rgba::new(0, 255, 0, 255)));
        assert_eq!(parse_color("CurrentColor"), Some(Color::CurrentColor));
        assert_eq!(rgba("lab(50 0 0)"), None);
    }

    #[test]
    fn color_mix() {
        assert_eq!(
            rgba("color-mix(in srgb, red, blue)"),
            Some(Rgba::new(128, 0, 128, 255))
        );
        assert_eq!(
            rgba("color-mix(in srgb, red 30%, blue)"),
            Some(Rgba::new(77, 0, 179, 255))
        );
        // Mixing with transparent keeps the color and scales the alpha (premultiplied).
        assert_eq!(
            rgba("color-mix(in srgb, #2ef2ff 10%, transparent)"),
            Some(Rgba::new(0x2e, 0xf2, 0xff, 25))
        );
        // Percentages summing below 100% scale the alpha.
        assert_eq!(
            rgba("color-mix(in srgb, red 20%, blue 30%)"),
            Some(Rgba::new(102, 0, 153, 128))
        );
        assert_eq!(
            rgba("color-mix(in oklab, white, black)").map(|c| c.a),
            Some(255)
        );
        assert_eq!(rgba("color-mix(in srgb, red, currentcolor)"), None);
        assert_eq!(rgba("color-mix(srgb, red, blue)"), None);
        assert_eq!(rgba("color-mix(in srgb, red 0%, blue 0%)"), None);
        assert_eq!(rgba("color-mix(in srgb, red 120%, blue)"), None);
        assert_eq!(rgba("color-mix(in srgb, red, blue, green)"), None);
    }
}
