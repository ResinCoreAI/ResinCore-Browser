//! Value parsing: numbers, lengths, colors, paints, `style` declarations and the small
//! stylesheet subset of `<style>` (simple selectors only).

/// A scanner over SVG number syntax (`1.5.5` is two numbers, `-1-2` is two numbers).
pub struct Numbers<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Numbers<'a> {
    /// Scans `s`.
    pub fn new(s: &'a str) -> Numbers<'a> {
        Numbers {
            b: s.as_bytes(),
            i: 0,
        }
    }

    /// Skips whitespace and at most one comma.
    pub fn skip_separators(&mut self) {
        let mut comma = false;
        while let Some(&c) = self.b.get(self.i) {
            if c.is_ascii_whitespace() {
                self.i += 1;
            } else if c == b',' && !comma {
                comma = true;
                self.i += 1;
            } else {
                break;
            }
        }
    }

    /// The next byte.
    pub fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    /// Consumes one byte.
    pub fn bump(&mut self) {
        self.i += 1;
    }

    /// The next number (after separators), `None` if there is none.
    pub fn number(&mut self) -> Option<f64> {
        self.skip_separators();
        let start = self.i;
        let b = self.b;
        let mut i = self.i;
        if matches!(b.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        let mut digits = false;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
            digits = true;
        }
        if b.get(i) == Some(&b'.') {
            i += 1;
            while b.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
                digits = true;
            }
        }
        if !digits {
            return None;
        }
        if matches!(b.get(i), Some(b'e' | b'E')) {
            let mut j = i + 1;
            if matches!(b.get(j), Some(b'+' | b'-')) {
                j += 1;
            }
            if b.get(j).is_some_and(u8::is_ascii_digit) {
                while b.get(j).is_some_and(u8::is_ascii_digit) {
                    j += 1;
                }
                i = j;
            }
        }
        let v: f64 = std::str::from_utf8(&b[start..i]).ok()?.parse().ok()?;
        self.i = i;
        v.is_finite().then_some(v)
    }

    /// An arc flag: a single `0` or `1`.
    pub fn flag(&mut self) -> Option<bool> {
        self.skip_separators();
        let v = match self.peek()? {
            b'0' => false,
            b'1' => true,
            _ => return None,
        };
        self.i += 1;
        Some(v)
    }

    /// Whether only separators remain.
    pub fn at_end(&mut self) -> bool {
        self.skip_separators();
        self.i >= self.b.len()
    }
}

/// A list of numbers; `None` if anything else is in it.
pub fn number_list(s: &str) -> Option<Vec<f64>> {
    let mut n = Numbers::new(s);
    let mut out = Vec::new();
    while !n.at_end() {
        out.push(n.number()?);
        if out.len() > 64 {
            return None;
        }
    }
    Some(out)
}

/// A length or percentage.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Length {
    /// User units.
    Px(f64),
    /// Percent of the reference length.
    Percent(f64),
}

impl Length {
    /// In user units, percentages of `reference`.
    pub fn resolve(self, reference: f64) -> f64 {
        match self {
            Length::Px(v) => v,
            Length::Percent(p) => p / 100.0 * reference,
        }
    }
}

/// Parses `<length-percentage>` (`em` = 16 px, `ex` = 8 px: no fonts here).
pub fn length(s: &str) -> Option<Length> {
    let s = s.trim();
    let mut n = Numbers::new(s);
    let v = n.number()?;
    let unit = s[n.i..].trim().to_ascii_lowercase();
    let k = match unit.as_str() {
        "" | "px" => 1.0,
        "%" => return Some(Length::Percent(v)),
        "pt" => 4.0 / 3.0,
        "pc" => 16.0,
        "mm" => 96.0 / 25.4,
        "cm" => 96.0 / 2.54,
        "in" => 96.0,
        "q" => 96.0 / 101.6,
        "em" | "rem" => 16.0,
        "ex" => 8.0,
        _ => return None,
    };
    let v = v * k;
    v.is_finite().then_some(Length::Px(v))
}

/// A non-premultiplied color, channels 0–255, alpha 0–1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    /// Red.
    pub r: u8,
    /// Green.
    pub g: u8,
    /// Blue.
    pub b: u8,
    /// Alpha, 0–1.
    pub a: f32,
}

impl Color {
    /// Opaque black.
    pub const BLACK: Color = Color {
        r: 0,
        g: 0,
        b: 0,
        a: 1.0,
    };
    const fn rgb(r: u8, g: u8, b: u8) -> Color {
        Color { r, g, b, a: 1.0 }
    }
}

/// A color value: a color or `currentColor`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ColorValue {
    /// A color.
    Color(Color),
    /// `currentColor`.
    Current,
}

/// Parses a CSS color (`#rgb[a]`, `#rrggbb[aa]`, `rgb[a]()`, `hsl[a]()`, names,
/// `transparent`, `currentColor`).
pub fn color(s: &str) -> Option<ColorValue> {
    let s = s.trim();
    let lower = s.to_ascii_lowercase();
    if lower == "currentcolor" {
        return Some(ColorValue::Current);
    }
    if lower == "transparent" {
        return Some(ColorValue::Color(Color {
            r: 0,
            g: 0,
            b: 0,
            a: 0.0,
        }));
    }
    if let Some(hex) = lower.strip_prefix('#') {
        return hex_color(hex).map(ColorValue::Color);
    }
    if let Some(open) = lower.find('(') {
        let name = lower[..open].trim();
        let args = lower[open + 1..].strip_suffix(')')?;
        return function_color(name, args).map(ColorValue::Color);
    }
    NAMED
        .binary_search_by(|(n, _)| n.cmp(&lower.as_str()))
        .ok()
        .map(|i| ColorValue::Color(NAMED[i].1))
}

fn hex_color(h: &str) -> Option<Color> {
    if !h.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let d = |i: usize| u8::from_str_radix(&h[i..i + 1], 16).ok().map(|v| v * 17);
    let dd = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    let (r, g, b, a) = match h.len() {
        3 => (d(0)?, d(1)?, d(2)?, 255),
        4 => (d(0)?, d(1)?, d(2)?, d(3)?),
        6 => (dd(0)?, dd(2)?, dd(4)?, 255),
        8 => (dd(0)?, dd(2)?, dd(4)?, dd(6)?),
        _ => return None,
    };
    Some(Color {
        r,
        g,
        b,
        a: f32::from(a) / 255.0,
    })
}

fn function_color(name: &str, args: &str) -> Option<Color> {
    let parts: Vec<&str> = args
        .split(|c: char| c == ',' || c == '/' || c.is_ascii_whitespace())
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() != 3 && parts.len() != 4 {
        return None;
    }
    let num = |p: &str| -> Option<(f64, bool)> {
        match p.strip_suffix('%') {
            Some(v) => v.parse::<f64>().ok().map(|v| (v, true)),
            None => p
                .strip_suffix("deg")
                .unwrap_or(p)
                .parse::<f64>()
                .ok()
                .map(|v| (v, false)),
        }
        .filter(|(v, _)| v.is_finite())
    };
    let alpha = match parts.get(3) {
        Some(p) => {
            let (v, pct) = num(p)?;
            (if pct { v / 100.0 } else { v }).clamp(0.0, 1.0) as f32
        }
        None => 1.0,
    };
    let to8 = |v: f64| v.round().clamp(0.0, 255.0) as u8;
    match name {
        "rgb" | "rgba" => {
            let ch = |p: &str| num(p).map(|(v, pct)| to8(if pct { v * 2.55 } else { v }));
            Some(Color {
                r: ch(parts[0])?,
                g: ch(parts[1])?,
                b: ch(parts[2])?,
                a: alpha,
            })
        }
        "hsl" | "hsla" => {
            let h = num(parts[0])?.0.rem_euclid(360.0) / 360.0;
            let s = (num(parts[1])?.0 / 100.0).clamp(0.0, 1.0);
            let l = (num(parts[2])?.0 / 100.0).clamp(0.0, 1.0);
            let q = if l < 0.5 {
                l * (1.0 + s)
            } else {
                l + s - l * s
            };
            let p = 2.0 * l - q;
            let hue = |t: f64| {
                let t = t.rem_euclid(1.0);
                if t < 1.0 / 6.0 {
                    p + (q - p) * 6.0 * t
                } else if t < 0.5 {
                    q
                } else if t < 2.0 / 3.0 {
                    p + (q - p) * (2.0 / 3.0 - t) * 6.0
                } else {
                    p
                }
            };
            Some(Color {
                r: to8(hue(h + 1.0 / 3.0) * 255.0),
                g: to8(hue(h) * 255.0),
                b: to8(hue(h - 1.0 / 3.0) * 255.0),
                a: alpha,
            })
        }
        _ => None,
    }
}

/// A `fill` / `stroke` value.
#[derive(Clone, Debug, PartialEq)]
pub enum Paint {
    /// `none`.
    None,
    /// A color or `currentColor`.
    Color(ColorValue),
    /// `url(#id)` with an optional fallback.
    Url(String, Option<ColorValue>),
}

/// Parses a paint; `None` if invalid (the property is then ignored).
pub fn paint(s: &str) -> Option<Paint> {
    let s = s.trim();
    if s.eq_ignore_ascii_case("none") {
        return Some(Paint::None);
    }
    if let Some(rest) = s.strip_prefix("url(") {
        let close = rest.find(')')?;
        let inner = rest[..close].trim().trim_matches(|c| c == '"' || c == '\'');
        let id = inner.strip_prefix('#')?.to_owned();
        let fallback = rest[close + 1..].trim();
        let fb = if fallback.is_empty() || fallback.eq_ignore_ascii_case("none") {
            None
        } else {
            Some(color(fallback)?)
        };
        return Some(Paint::Url(id, fb));
    }
    color(s).map(Paint::Color)
}

/// `name: value` pairs of a declaration block (`style` attribute or a rule body); comments
/// removed, `!important` dropped.
pub fn declarations(s: &str) -> Vec<(String, String)> {
    let s = strip_comments(s);
    s.split(';')
        .filter_map(|d| {
            let (n, v) = d.split_once(':')?;
            let n = n.trim().to_ascii_lowercase();
            let v = v.trim();
            let v = v
                .strip_suffix("!important")
                .map_or(v, str::trim_end)
                .to_owned();
            (!n.is_empty()).then_some((n, v))
        })
        .collect()
}

fn strip_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(p) = rest.find("/*") {
        out.push_str(&rest[..p]);
        rest = match rest[p + 2..].find("*/") {
            Some(e) => &rest[p + 2 + e + 2..],
            None => "",
        };
    }
    out.push_str(rest);
    out
}

/// A compound selector: optional type, ids and classes (`*` is no type).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Selector {
    /// Element name.
    pub tag: Option<String>,
    /// `#id`.
    pub id: Option<String>,
    /// `.class` names.
    pub classes: Vec<String>,
}

impl Selector {
    /// Specificity as one comparable number.
    pub fn specificity(&self) -> u32 {
        u32::from(self.id.is_some()) * 10_000
            + self.classes.len() as u32 * 100
            + u32::from(self.tag.is_some())
    }
}

/// One stylesheet rule.
#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    /// Selector.
    pub selector: Selector,
    /// Declarations.
    pub decls: Vec<(String, String)>,
    /// Source order.
    pub order: usize,
}

/// Parses the rules of a `<style>` sheet that this renderer understands: compound selectors
/// of a type, ids and classes. Rules with other selectors and at-rules are skipped. At most
/// `max` rules are kept.
pub fn stylesheet(css: &str, max: usize) -> Vec<Rule> {
    let css = strip_comments(css);
    let b = css.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let mut order = 0;
    while i < b.len() && out.len() < max {
        let Some(open) = b[i..].iter().position(|&c| c == b'{').map(|p| p + i) else {
            break;
        };
        let prelude = css[i..open].trim();
        // The matching close brace (nested blocks of at-rules are skipped whole).
        let mut depth = 0usize;
        let mut close = b.len();
        for (j, &c) in b.iter().enumerate().skip(open) {
            match c {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        close = j;
                        break;
                    }
                }
                _ => {}
            }
        }
        let body = css.get(open + 1..close).unwrap_or("");
        i = (close + 1).min(b.len());
        if prelude.starts_with('@') {
            continue;
        }
        let decls = declarations(body);
        for sel in prelude.split(',') {
            if let Some(selector) = compound(sel.trim()) {
                out.push(Rule {
                    selector,
                    decls: decls.clone(),
                    order,
                });
                order += 1;
                if out.len() >= max {
                    break;
                }
            }
        }
    }
    out
}

fn compound(s: &str) -> Option<Selector> {
    if s.is_empty()
        || s.contains(|c: char| c.is_ascii_whitespace() || matches!(c, '>' | '+' | '~' | ':' | '['))
    {
        return None;
    }
    let mut sel = Selector::default();
    let mut rest = s;
    let ident_end = |r: &str| r.find(['#', '.']).unwrap_or(r.len());
    let head = ident_end(rest);
    if head > 0 {
        let tag = &rest[..head];
        if tag != "*" {
            sel.tag = Some(tag.to_owned());
        }
        rest = &rest[head..];
    }
    while let Some(c) = rest.chars().next() {
        let r = &rest[1..];
        let end = ident_end(r);
        let name = &r[..end];
        if name.is_empty() {
            return None;
        }
        match c {
            '#' => sel.id = Some(name.to_owned()),
            '.' => sel.classes.push(name.to_owned()),
            _ => return None,
        }
        rest = &r[end..];
    }
    Some(sel)
}

/// The CSS named colors, sorted by name.
static NAMED: &[(&str, Color)] = &[
    ("aliceblue", Color::rgb(240, 248, 255)),
    ("antiquewhite", Color::rgb(250, 235, 215)),
    ("aqua", Color::rgb(0, 255, 255)),
    ("aquamarine", Color::rgb(127, 255, 212)),
    ("azure", Color::rgb(240, 255, 255)),
    ("beige", Color::rgb(245, 245, 220)),
    ("bisque", Color::rgb(255, 228, 196)),
    ("black", Color::rgb(0, 0, 0)),
    ("blanchedalmond", Color::rgb(255, 235, 205)),
    ("blue", Color::rgb(0, 0, 255)),
    ("blueviolet", Color::rgb(138, 43, 226)),
    ("brown", Color::rgb(165, 42, 42)),
    ("burlywood", Color::rgb(222, 184, 135)),
    ("cadetblue", Color::rgb(95, 158, 160)),
    ("chartreuse", Color::rgb(127, 255, 0)),
    ("chocolate", Color::rgb(210, 105, 30)),
    ("coral", Color::rgb(255, 127, 80)),
    ("cornflowerblue", Color::rgb(100, 149, 237)),
    ("cornsilk", Color::rgb(255, 248, 220)),
    ("crimson", Color::rgb(220, 20, 60)),
    ("cyan", Color::rgb(0, 255, 255)),
    ("darkblue", Color::rgb(0, 0, 139)),
    ("darkcyan", Color::rgb(0, 139, 139)),
    ("darkgoldenrod", Color::rgb(184, 134, 11)),
    ("darkgray", Color::rgb(169, 169, 169)),
    ("darkgreen", Color::rgb(0, 100, 0)),
    ("darkgrey", Color::rgb(169, 169, 169)),
    ("darkkhaki", Color::rgb(189, 183, 107)),
    ("darkmagenta", Color::rgb(139, 0, 139)),
    ("darkolivegreen", Color::rgb(85, 107, 47)),
    ("darkorange", Color::rgb(255, 140, 0)),
    ("darkorchid", Color::rgb(153, 50, 204)),
    ("darkred", Color::rgb(139, 0, 0)),
    ("darksalmon", Color::rgb(233, 150, 122)),
    ("darkseagreen", Color::rgb(143, 188, 143)),
    ("darkslateblue", Color::rgb(72, 61, 139)),
    ("darkslategray", Color::rgb(47, 79, 79)),
    ("darkslategrey", Color::rgb(47, 79, 79)),
    ("darkturquoise", Color::rgb(0, 206, 209)),
    ("darkviolet", Color::rgb(148, 0, 211)),
    ("deeppink", Color::rgb(255, 20, 147)),
    ("deepskyblue", Color::rgb(0, 191, 255)),
    ("dimgray", Color::rgb(105, 105, 105)),
    ("dimgrey", Color::rgb(105, 105, 105)),
    ("dodgerblue", Color::rgb(30, 144, 255)),
    ("firebrick", Color::rgb(178, 34, 34)),
    ("floralwhite", Color::rgb(255, 250, 240)),
    ("forestgreen", Color::rgb(34, 139, 34)),
    ("fuchsia", Color::rgb(255, 0, 255)),
    ("gainsboro", Color::rgb(220, 220, 220)),
    ("ghostwhite", Color::rgb(248, 248, 255)),
    ("gold", Color::rgb(255, 215, 0)),
    ("goldenrod", Color::rgb(218, 165, 32)),
    ("gray", Color::rgb(128, 128, 128)),
    ("green", Color::rgb(0, 128, 0)),
    ("greenyellow", Color::rgb(173, 255, 47)),
    ("grey", Color::rgb(128, 128, 128)),
    ("honeydew", Color::rgb(240, 255, 240)),
    ("hotpink", Color::rgb(255, 105, 180)),
    ("indianred", Color::rgb(205, 92, 92)),
    ("indigo", Color::rgb(75, 0, 130)),
    ("ivory", Color::rgb(255, 255, 240)),
    ("khaki", Color::rgb(240, 230, 140)),
    ("lavender", Color::rgb(230, 230, 250)),
    ("lavenderblush", Color::rgb(255, 240, 245)),
    ("lawngreen", Color::rgb(124, 252, 0)),
    ("lemonchiffon", Color::rgb(255, 250, 205)),
    ("lightblue", Color::rgb(173, 216, 230)),
    ("lightcoral", Color::rgb(240, 128, 128)),
    ("lightcyan", Color::rgb(224, 255, 255)),
    ("lightgoldenrodyellow", Color::rgb(250, 250, 210)),
    ("lightgray", Color::rgb(211, 211, 211)),
    ("lightgreen", Color::rgb(144, 238, 144)),
    ("lightgrey", Color::rgb(211, 211, 211)),
    ("lightpink", Color::rgb(255, 182, 193)),
    ("lightsalmon", Color::rgb(255, 160, 122)),
    ("lightseagreen", Color::rgb(32, 178, 170)),
    ("lightskyblue", Color::rgb(135, 206, 250)),
    ("lightslategray", Color::rgb(119, 136, 153)),
    ("lightslategrey", Color::rgb(119, 136, 153)),
    ("lightsteelblue", Color::rgb(176, 196, 222)),
    ("lightyellow", Color::rgb(255, 255, 224)),
    ("lime", Color::rgb(0, 255, 0)),
    ("limegreen", Color::rgb(50, 205, 50)),
    ("linen", Color::rgb(250, 240, 230)),
    ("magenta", Color::rgb(255, 0, 255)),
    ("maroon", Color::rgb(128, 0, 0)),
    ("mediumaquamarine", Color::rgb(102, 205, 170)),
    ("mediumblue", Color::rgb(0, 0, 205)),
    ("mediumorchid", Color::rgb(186, 85, 211)),
    ("mediumpurple", Color::rgb(147, 112, 219)),
    ("mediumseagreen", Color::rgb(60, 179, 113)),
    ("mediumslateblue", Color::rgb(123, 104, 238)),
    ("mediumspringgreen", Color::rgb(0, 250, 154)),
    ("mediumturquoise", Color::rgb(72, 209, 204)),
    ("mediumvioletred", Color::rgb(199, 21, 133)),
    ("midnightblue", Color::rgb(25, 25, 112)),
    ("mintcream", Color::rgb(245, 255, 250)),
    ("mistyrose", Color::rgb(255, 228, 225)),
    ("moccasin", Color::rgb(255, 228, 181)),
    ("navajowhite", Color::rgb(255, 222, 173)),
    ("navy", Color::rgb(0, 0, 128)),
    ("oldlace", Color::rgb(253, 245, 230)),
    ("olive", Color::rgb(128, 128, 0)),
    ("olivedrab", Color::rgb(107, 142, 35)),
    ("orange", Color::rgb(255, 165, 0)),
    ("orangered", Color::rgb(255, 69, 0)),
    ("orchid", Color::rgb(218, 112, 214)),
    ("palegoldenrod", Color::rgb(238, 232, 170)),
    ("palegreen", Color::rgb(152, 251, 152)),
    ("paleturquoise", Color::rgb(175, 238, 238)),
    ("palevioletred", Color::rgb(219, 112, 147)),
    ("papayawhip", Color::rgb(255, 239, 213)),
    ("peachpuff", Color::rgb(255, 218, 185)),
    ("peru", Color::rgb(205, 133, 63)),
    ("pink", Color::rgb(255, 192, 203)),
    ("plum", Color::rgb(221, 160, 221)),
    ("powderblue", Color::rgb(176, 224, 230)),
    ("purple", Color::rgb(128, 0, 128)),
    ("rebeccapurple", Color::rgb(102, 51, 153)),
    ("red", Color::rgb(255, 0, 0)),
    ("rosybrown", Color::rgb(188, 143, 143)),
    ("royalblue", Color::rgb(65, 105, 225)),
    ("saddlebrown", Color::rgb(139, 69, 19)),
    ("salmon", Color::rgb(250, 128, 114)),
    ("sandybrown", Color::rgb(244, 164, 96)),
    ("seagreen", Color::rgb(46, 139, 87)),
    ("seashell", Color::rgb(255, 245, 238)),
    ("sienna", Color::rgb(160, 82, 45)),
    ("silver", Color::rgb(192, 192, 192)),
    ("skyblue", Color::rgb(135, 206, 235)),
    ("slateblue", Color::rgb(106, 90, 205)),
    ("slategray", Color::rgb(112, 128, 144)),
    ("slategrey", Color::rgb(112, 128, 144)),
    ("snow", Color::rgb(255, 250, 250)),
    ("springgreen", Color::rgb(0, 255, 127)),
    ("steelblue", Color::rgb(70, 130, 180)),
    ("tan", Color::rgb(210, 180, 140)),
    ("teal", Color::rgb(0, 128, 128)),
    ("thistle", Color::rgb(216, 191, 216)),
    ("tomato", Color::rgb(255, 99, 71)),
    ("turquoise", Color::rgb(64, 224, 208)),
    ("violet", Color::rgb(238, 130, 238)),
    ("wheat", Color::rgb(245, 222, 179)),
    ("white", Color::rgb(255, 255, 255)),
    ("whitesmoke", Color::rgb(245, 245, 245)),
    ("yellow", Color::rgb(255, 255, 0)),
    ("yellowgreen", Color::rgb(154, 205, 50)),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn c(s: &str) -> Color {
        match color(s) {
            Some(ColorValue::Color(c)) => c,
            other => panic!("{s}: {other:?}"),
        }
    }

    #[test]
    fn named_table_is_sorted() {
        assert!(NAMED.windows(2).all(|w| w[0].0 < w[1].0));
    }

    #[test]
    fn colors() {
        assert_eq!(c("#f00"), Color::rgb(255, 0, 0));
        assert_eq!(c("#00FF0080").a, 128.0 / 255.0);
        assert_eq!(c("RebeccaPurple"), Color::rgb(102, 51, 153));
        assert_eq!(c("rgb(10, 20, 30)"), Color::rgb(10, 20, 30));
        assert_eq!(c("rgb(100% 0% 50% / 50%)").a, 0.5);
        assert_eq!(c("hsl(120, 100%, 25%)"), Color::rgb(0, 128, 0));
        assert_eq!(c("transparent").a, 0.0);
        assert_eq!(color("currentColor"), Some(ColorValue::Current));
        assert_eq!(color("#ggg"), None);
        assert_eq!(color("rgb(1,2)"), None);
        assert_eq!(color("nosuch"), None);
    }

    #[test]
    fn paints_and_lengths() {
        assert_eq!(paint("none"), Some(Paint::None));
        assert_eq!(
            paint("url(#g) red").map(|p| matches!(p, Paint::Url(ref id, Some(_)) if id == "g")),
            Some(true)
        );
        assert_eq!(paint("url('#g')"), Some(Paint::Url("g".into(), None)));
        assert_eq!(paint("url(other.svg#g)"), None);
        assert_eq!(length("1in"), Some(Length::Px(96.0)));
        assert_eq!(length("50%"), Some(Length::Percent(50.0)));
        assert_eq!(length("3 px"), Some(Length::Px(3.0)));
        assert_eq!(length("3furlongs"), None);
        assert_eq!(length(""), None);
        assert_eq!(number_list("1,2 3e1 -4"), Some(vec![1.0, 2.0, 30.0, -4.0]));
        assert_eq!(number_list("1 x"), None);
    }

    #[test]
    fn sheets() {
        let r = stylesheet(
            "/* x */ .a, path#b.c { fill: red !important; stroke:blue } \
             @media print { .a { fill: green } } g > .a { fill: pink } *{opacity:.5}",
            100,
        );
        assert_eq!(r.len(), 3);
        assert_eq!(r[0].selector.classes, vec!["a"]);
        assert_eq!(r[1].selector.tag.as_deref(), Some("path"));
        assert_eq!(r[1].selector.id.as_deref(), Some("b"));
        assert_eq!(r[1].decls[0], ("fill".into(), "red".into()));
        assert_eq!(r[2].selector, Selector::default());
        assert!(r[1].selector.specificity() > r[0].selector.specificity());
        assert_eq!(stylesheet(".a{fill:red}.b{fill:red}", 1).len(), 1);
        assert!(stylesheet("{{{{", 10).is_empty());
    }
}
