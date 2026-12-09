//! Presentational hints: HTML attributes that map to CSS properties (HTML Standard §15
//! "Rendering"; phase-3 design §6.1 "Presentational attribute").
//!
//! [`collect`] turns the attributes of one HTML element (and, for table cells, of the table
//! they belong to) into ordinary declarations. The cascade applies them as author-level
//! declarations with specificity zero, before every author rule (HTML §15.1), only when
//! [`crate::StyleOptions::presentational_hints`] is on.
//!
//! Covered: `body` (`bgcolor`, `text`, margins), `font` (`color`, `face`, `size`), `table`
//! (`width`, `height`, `align`, `bgcolor`, `border`, `bordercolor`, `cellspacing`,
//! `cellpadding` on its cells), `tr`/`td`/`th`/row groups (`align`, `valign`, `bgcolor`,
//! `width`, `height`, `nowrap`), `col`/`colgroup` (`width`, `valign`), `caption` (`align`),
//! `div`/`p`/`h1`–`h6` (`align`), `hr` (`width`, `align`, `color`, `noshade`, `size`),
//! `img`/`object`/`embed`/`iframe`/`video`/`canvas` (`width`, `height`, `align`, `hspace`,
//! `vspace`, `border` on `img`/`object`), `input type=image` (`width`, `height`); `width`
//! with `height` also give `img`, `video` and `input type=image` an `aspect-ratio: auto
//! w / h`, `br` (`clear`), lists (`type`).
//! Not covered: `link`/`vlink`/`alink` on `body` (they need a selector), `background`
//! (images are out of scope), `frame`/`rules` on `table`, `-webkit-center` for `align=center`
//! on blocks (only `text-align: center` is set).
//!
//! Every parser here is bounded (attribute values are scanned at most once, legacy colors
//! look at no more than 128 characters, `face` keeps at most [`MAX_FACES`] names) and never
//! panics.

use resincore_dom::{Namespace, NodeRef};

use crate::generated::{Kw, NAMED_COLORS, PropId};
use crate::sheet::{Decl, Family, R32, SheetData, Target, Value};
use crate::values::{Rgba, Unit, lower_into};

/// Most families kept from a `<font face>` list.
pub(crate) const MAX_FACES: usize = 32;

/// Largest pixel value a hint produces (2^24 px, the crate's length limit).
const MAX_PX: f64 = (1u32 << 24) as f64;

/// Append the presentational hints of `el` to `out.decls`; returns their range (empty for
/// elements outside the HTML namespace and elements without hints).
pub(crate) fn collect(el: NodeRef<'_>, out: &mut SheetData) -> R32 {
    let start = out.decls.len() as u32;
    if el.namespace() == Namespace::Svg {
        return svg_presentation(el, out);
    }
    if el.namespace() != Namespace::Html {
        return R32::EMPTY;
    }
    let name = el.local_name();
    let mut h = Hints { out };
    if matches!(name, "td" | "th") {
        if let Some(table) = cell_table(el) {
            h.cell_from_table(table);
        }
    }
    let mut size = (None, None);
    let mut image_input = false;
    for a in el.attrs() {
        if a.ns == Namespace::None {
            h.attr(name, a.name_str, a.value);
            match a.name_str {
                "width" => size.0 = Some(a.value),
                "height" => size.1 = Some(a.value),
                "type" => image_input = a.value.eq_ignore_ascii_case("image"),
                _ => {}
            }
        }
    }
    if name == "input" && image_input {
        // An image button maps `width` and `height` like an `img` (HTML §15.4.3).
        h.attr("img", "width", size.0.unwrap_or(""));
        h.attr("img", "height", size.1.unwrap_or(""));
    }
    if matches!(name, "img" | "video") || (name == "input" && image_input) {
        h.aspect_ratio(size.0, size.1);
    }
    R32::new(start, h.out.decls.len() as u32)
}

/// SVG presentation attributes mapped to CSS (SVG 2 §6.6) for elements in the SVG namespace:
/// the paint properties and `color`.
const SVG_PRESENTATION: &[&str] = &[
    "fill",
    "fill-opacity",
    "fill-rule",
    "stroke",
    "stroke-width",
    "stroke-opacity",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "color",
];

/// Longest presentation attribute value parsed (bytes).
const MAX_SVG_ATTR: usize = 4096;

/// The presentation attributes of SVG element `el`, parsed as declarations of their property
/// (an invalid value is ignored, like an invalid declaration).
pub(crate) fn svg_presentation(el: NodeRef<'_>, out: &mut SheetData) -> R32 {
    let start = out.decls.len() as u32;
    for a in el.attrs() {
        if a.ns != Namespace::None
            || a.value.len() > MAX_SVG_ATTR
            || !SVG_PRESENTATION.contains(&a.name_str)
        {
            continue;
        }
        let (items, _) = crate::syntax::tokenize_items(a.value, 4096, 0);
        // A value is one declaration value only: `;` or `!` would end it or mark it.
        let stray = items.iter().any(|i| {
            matches!(
                i,
                crate::syntax::Item::Token(
                    crate::syntax::Token::Semicolon | crate::syntax::Token::Delim('!')
                )
            )
        });
        if !stray {
            crate::props::parse_declaration(out, a.name_str, &items, 0, items.len(), false);
        }
    }
    R32::new(start, out.decls.len() as u32)
}

/// The `table` a `td`/`th` belongs to: `table > tr > td` or `table > (thead|tbody|tfoot) >
/// tr > td` (HTML §15.3.8 selectors).
fn cell_table(cell: NodeRef<'_>) -> Option<NodeRef<'_>> {
    let html = |n: NodeRef<'_>, names: &[&str]| {
        n.namespace() == Namespace::Html && names.contains(&n.local_name())
    };
    let tr = cell.parent().filter(|n| html(*n, &["tr"]))?;
    let up = tr.parent()?;
    if html(up, &["table"]) {
        return Some(up);
    }
    if html(up, &["thead", "tbody", "tfoot"]) {
        return up.parent().filter(|n| html(*n, &["table"]));
    }
    None
}

struct Hints<'o> {
    out: &'o mut SheetData,
}

impl Hints<'_> {
    fn push(&mut self, p: PropId, value: Value) {
        self.out.decls.push(Decl {
            target: Target::Prop(p),
            important: false,
            value,
        });
    }

    fn sides(&mut self, props: [PropId; 4], value: Value) {
        for p in props {
            self.push(p, value);
        }
    }

    fn px(v: f64) -> Value {
        Value::Len(v as f32, Unit::Px)
    }

    fn dim(d: Dim) -> Value {
        match d {
            Dim::Px(v) => Value::Len(v as f32, Unit::Px),
            Dim::Percent(v) => Value::Len(v as f32, Unit::Percent),
        }
    }

    /// Hints a cell takes from its table: `cellpadding`, and the 1px inset cell borders of a
    /// table with a non-zero `border` (`bordercolor` colors them too).
    fn cell_from_table(&mut self, table: NodeRef<'_>) {
        let mut border = None;
        let mut color = None;
        let mut padding = None;
        for a in table.attrs().filter(|a| a.ns == Namespace::None) {
            match a.name_str {
                "cellpadding" => padding = non_negative_integer(a.value),
                "border" => border = Some(table_border(a.value)),
                "bordercolor" => color = legacy_color(a.value),
                _ => {}
            }
        }
        if let Some(p) = padding {
            self.sides(PADDING, Self::px(p as f64));
        }
        if border.is_some_and(|b| b > 0) {
            self.sides(BORDER_WIDTH, Self::px(1.0));
            self.sides(BORDER_STYLE, Value::Kw(Kw::Inset));
            if let Some(c) = color {
                self.sides(BORDER_COLOR, Value::Color(c));
            }
        }
    }

    /// "Map to the aspect-ratio property (using dimension rules)" (HTML §15.4.3): both
    /// attributes parse as non-zero pixel dimensions, so the element gets
    /// `aspect-ratio: auto w / h` (the natural ratio wins once the image is known).
    fn aspect_ratio(&mut self, w: Option<&str>, h: Option<&str>) {
        let px = |v: Option<&str>| match dimension(v?)? {
            Dim::Px(p) if p > 0.0 => Some(p),
            _ => None,
        };
        if let (Some(w), Some(h)) = (px(w), px(h)) {
            self.push(PropId::AspectRatio, Value::Ratio(w as f32, h as f32, true));
        }
    }

    fn attr(&mut self, el: &str, attr: &str, v: &str) {
        use PropId as P;
        let table_part = matches!(el, "tr" | "td" | "th" | "thead" | "tbody" | "tfoot");
        match attr {
            "bgcolor" if el == "body" || el == "table" || table_part => {
                if let Some(c) = legacy_color(v) {
                    self.push(P::BackgroundColor, Value::Color(c));
                }
            }
            "text" if el == "body" => {
                if let Some(c) = legacy_color(v) {
                    self.push(P::Color, Value::Color(c));
                }
            }
            "marginwidth" | "marginheight" | "leftmargin" | "rightmargin" | "topmargin"
            | "bottommargin"
                if el == "body" =>
            {
                if let Some(n) = non_negative_integer(v) {
                    let props: &[PropId] = match attr {
                        "marginwidth" => &[P::MarginLeft, P::MarginRight],
                        "marginheight" => &[P::MarginTop, P::MarginBottom],
                        "leftmargin" => &[P::MarginLeft],
                        "rightmargin" => &[P::MarginRight],
                        "topmargin" => &[P::MarginTop],
                        _ => &[P::MarginBottom],
                    };
                    for &p in props {
                        self.push(p, Self::px(n as f64));
                    }
                }
            }
            "color" if el == "font" => {
                if let Some(c) = legacy_color(v) {
                    self.push(P::Color, Value::Color(c));
                }
            }
            "face" if el == "font" => self.face(v),
            "size" if el == "font" => {
                if let Some(k) = legacy_font_size(v) {
                    self.push(P::FontSize, Value::Kw(k));
                }
            }
            "width" => {
                let d = match el {
                    "table" | "td" | "th" => non_zero_dimension(v),
                    "col" | "colgroup" | "hr" | "img" | "object" | "embed" | "iframe" | "video"
                    | "canvas" => dimension(v),
                    _ => None,
                };
                if let Some(d) = d {
                    self.push(P::Width, Self::dim(d));
                }
            }
            "height" => {
                let d = match el {
                    "table" | "tr" | "td" | "th" | "img" | "object" | "embed" | "iframe"
                    | "video" | "canvas" => dimension(v),
                    _ => None,
                };
                if let Some(d) = d {
                    self.push(P::Height, Self::dim(d));
                }
            }
            "align" => self.align(el, v),
            "valign" if table_part || el == "col" || el == "colgroup" => {
                let k = match ascii_lower(v).as_deref() {
                    Some("top") => Kw::Top,
                    Some("middle") => Kw::Middle,
                    Some("bottom") => Kw::Bottom,
                    Some("baseline") => Kw::Baseline,
                    _ => return,
                };
                self.push(P::VerticalAlign, Value::Kw(k));
            }
            "nowrap" if el == "td" || el == "th" => {
                self.push(P::WhiteSpace, Value::Kw(Kw::Nowrap));
            }
            "border" if el == "table" => {
                let n = table_border(v);
                self.sides(BORDER_WIDTH, Self::px(n as f64));
                if n > 0 {
                    self.sides(BORDER_STYLE, Value::Kw(Kw::Outset));
                }
            }
            "border" if el == "img" || el == "object" => {
                if let Some(n) = non_negative_integer(v) {
                    self.sides(BORDER_WIDTH, Self::px(n as f64));
                    self.sides(BORDER_STYLE, Value::Kw(Kw::Solid));
                }
            }
            "bordercolor" if el == "table" => {
                if let Some(c) = legacy_color(v) {
                    self.sides(BORDER_COLOR, Value::Color(c));
                }
            }
            "cellspacing" if el == "table" => {
                if let Some(n) = non_negative_integer(v) {
                    let x = n as f32;
                    self.push(P::BorderSpacing, Value::Pair(x, Unit::Px, x, Unit::Px));
                }
            }
            "hspace" | "vspace"
                if matches!(el, "img" | "object" | "embed" | "iframe" | "video") =>
            {
                if let Some(d) = dimension(v) {
                    let props = if attr == "hspace" {
                        [P::MarginLeft, P::MarginRight]
                    } else {
                        [P::MarginTop, P::MarginBottom]
                    };
                    for p in props {
                        self.push(p, Self::dim(d));
                    }
                }
            }
            "color" if el == "hr" => {
                if let Some(c) = legacy_color(v) {
                    self.sides(BORDER_COLOR, Value::Color(c));
                    self.push(P::BackgroundColor, Value::Color(c));
                }
            }
            "noshade" if el == "hr" => {
                self.sides(BORDER_STYLE, Value::Kw(Kw::Solid));
            }
            "size" if el == "hr" => match non_negative_integer(v) {
                Some(1) => self.push(P::BorderBottomWidth, Self::px(0.0)),
                Some(n) if n > 1 => self.push(P::Height, Self::px((n - 2) as f64)),
                _ => {}
            },
            "clear" if el == "br" => {
                let k = match ascii_lower(v).as_deref() {
                    Some("left") => Kw::Left,
                    Some("right") => Kw::Right,
                    Some("all" | "both") => Kw::Both,
                    _ => return,
                };
                self.push(P::Clear, Value::Kw(k));
            }
            "type" if matches!(el, "ol" | "ul" | "li") => {
                let k = match v {
                    "1" if el != "ul" => Kw::Decimal,
                    "a" if el != "ul" => Kw::LowerAlpha,
                    "A" if el != "ul" => Kw::UpperAlpha,
                    "i" if el != "ul" => Kw::LowerRoman,
                    "I" if el != "ul" => Kw::UpperRoman,
                    _ if el == "ol" => return,
                    _ => match ascii_lower(v).as_deref() {
                        Some("disc") => Kw::Disc,
                        Some("circle") => Kw::Circle,
                        Some("square") => Kw::Square,
                        _ => return,
                    },
                };
                self.push(P::ListStyleType, Value::Kw(k));
            }
            _ => {}
        }
    }

    fn align(&mut self, el: &str, v: &str) {
        use PropId as P;
        let Some(a) = ascii_lower(v) else { return };
        let a = a.as_str();
        match el {
            "table" => match a {
                "left" => self.push(P::Float, Value::Kw(Kw::Left)),
                "right" => self.push(P::Float, Value::Kw(Kw::Right)),
                "center" => {
                    self.push(P::MarginLeft, Value::Kw(Kw::Auto));
                    self.push(P::MarginRight, Value::Kw(Kw::Auto));
                }
                _ => {}
            },
            "img" | "object" | "embed" | "iframe" | "video" | "input" => {
                let (p, k) = match a {
                    "left" => (P::Float, Kw::Left),
                    "right" => (P::Float, Kw::Right),
                    "top" => (P::VerticalAlign, Kw::Top),
                    "middle" | "absmiddle" | "abscenter" => (P::VerticalAlign, Kw::Middle),
                    "bottom" | "baseline" => (P::VerticalAlign, Kw::Baseline),
                    "texttop" => (P::VerticalAlign, Kw::TextTop),
                    "absbottom" => (P::VerticalAlign, Kw::Bottom),
                    _ => return,
                };
                self.push(p, Value::Kw(k));
            }
            "hr" => {
                let (l, r) = match a {
                    "left" => (Self::px(0.0), Value::Kw(Kw::Auto)),
                    "right" => (Value::Kw(Kw::Auto), Self::px(0.0)),
                    "center" => (Value::Kw(Kw::Auto), Value::Kw(Kw::Auto)),
                    _ => return,
                };
                self.push(P::MarginLeft, l);
                self.push(P::MarginRight, r);
            }
            "caption" => match a {
                "top" => self.push(P::CaptionSide, Value::Kw(Kw::Top)),
                "bottom" => self.push(P::CaptionSide, Value::Kw(Kw::Bottom)),
                _ => self.text_align(a),
            },
            "div" | "tr" | "td" | "th" | "thead" | "tbody" | "tfoot" | "p" | "h1" | "h2" | "h3"
            | "h4" | "h5" | "h6" | "legend" => self.text_align(a),
            _ => {}
        }
    }

    fn text_align(&mut self, a: &str) {
        let k = match a {
            "left" => Kw::Left,
            "right" => Kw::Right,
            "center" | "middle" => Kw::Center,
            "justify" => Kw::Justify,
            _ => return,
        };
        self.push(PropId::TextAlign, Value::Kw(k));
    }

    /// `<font face>`: a comma-separated family list (generic names become generics).
    fn face(&mut self, v: &str) {
        const GENERIC: &[(&str, Kw)] = &[
            ("serif", Kw::Serif),
            ("sans-serif", Kw::SansSerif),
            ("monospace", Kw::Monospace),
            ("cursive", Kw::Cursive),
            ("fantasy", Kw::Fantasy),
            ("system-ui", Kw::SystemUi),
        ];
        let start = self.out.families.len() as u32;
        for part in v.split(',').take(MAX_FACES) {
            let name = part
                .trim_matches(|c: char| c.is_ascii_whitespace())
                .trim_matches(|c| c == '"' || c == '\'');
            if name.is_empty() {
                continue;
            }
            let generic = GENERIC
                .iter()
                .find(|(g, _)| name.eq_ignore_ascii_case(g))
                .map(|(_, k)| *k);
            let f = match generic {
                Some(k) => Family::Generic(k),
                None => Family::Named(self.out.push_str(name)),
            };
            self.out.families.push(f);
        }
        let end = self.out.families.len() as u32;
        if end > start {
            self.push(PropId::FontFamily, Value::Families(R32::new(start, end)));
        }
    }
}

const PADDING: [PropId; 4] = [
    PropId::PaddingTop,
    PropId::PaddingRight,
    PropId::PaddingBottom,
    PropId::PaddingLeft,
];
const BORDER_WIDTH: [PropId; 4] = [
    PropId::BorderTopWidth,
    PropId::BorderRightWidth,
    PropId::BorderBottomWidth,
    PropId::BorderLeftWidth,
];
const BORDER_STYLE: [PropId; 4] = [
    PropId::BorderTopStyle,
    PropId::BorderRightStyle,
    PropId::BorderBottomStyle,
    PropId::BorderLeftStyle,
];
const BORDER_COLOR: [PropId; 4] = [
    PropId::BorderTopColor,
    PropId::BorderRightColor,
    PropId::BorderBottomColor,
    PropId::BorderLeftColor,
];

/// Lowercase copy of a short ASCII keyword attribute (`None` when longer than 16 bytes).
fn ascii_lower(v: &str) -> Option<String> {
    let mut buf = [0u8; 16];
    let t = v.trim_matches(|c: char| c.is_ascii_whitespace());
    lower_into(t, &mut buf).map(str::to_string)
}

/// `table border`: a non-negative integer; present but unparsable means 1 (HTML §15.3.8).
fn table_border(v: &str) -> u32 {
    non_negative_integer(v).unwrap_or(1)
}

/// HTML "rules for parsing non-negative integers" (capped at 2^24).
pub(crate) fn non_negative_integer(v: &str) -> Option<u32> {
    let t = v.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let t = t.strip_prefix('+').unwrap_or(t);
    let mut n: u32 = 0;
    let mut any = false;
    for b in t.bytes() {
        if !b.is_ascii_digit() {
            break;
        }
        any = true;
        n = n.saturating_mul(10).saturating_add((b - b'0') as u32);
    }
    any.then_some(n.min(1 << 24))
}

/// A dimension value: pixels or a percentage.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Dim {
    Px(f64),
    Percent(f64),
}

/// HTML "rules for parsing dimension values": leading digits with an optional fraction,
/// then `%` for a percentage; anything after is ignored.
pub(crate) fn dimension(v: &str) -> Option<Dim> {
    let t = v.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let b = t.as_bytes();
    let mut i = 0;
    let mut value = 0.0f64;
    while let Some(d) = b.get(i).filter(|d| d.is_ascii_digit()) {
        value = (value * 10.0 + (d - b'0') as f64).min(MAX_PX);
        i += 1;
    }
    if i == 0 {
        return None;
    }
    if b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
        i += 1;
        let mut scale = 0.1;
        while let Some(d) = b.get(i).filter(|d| d.is_ascii_digit()) {
            value += (d - b'0') as f64 * scale;
            scale /= 10.0;
            i += 1;
        }
    }
    Some(if b.get(i) == Some(&b'%') {
        Dim::Percent(value)
    } else {
        Dim::Px(value)
    })
}

/// HTML "rules for parsing non-zero dimension values".
pub(crate) fn non_zero_dimension(v: &str) -> Option<Dim> {
    match dimension(v)? {
        Dim::Px(x) | Dim::Percent(x) if x == 0.0 => None,
        d => Some(d),
    }
}

/// HTML "rules for parsing a legacy font size": `[+-]?digits`, relative to 3, clamped to
/// 1..=7, as the `font-size` keyword of that size.
pub(crate) fn legacy_font_size(v: &str) -> Option<Kw> {
    let t = v.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let (mode, digits) = match t.as_bytes().first() {
        Some(b'+') => (1, &t[1..]),
        Some(b'-') => (-1, &t[1..]),
        _ => (0, t),
    };
    let n = non_negative_integer_strict(digits)? as i64;
    let size = match mode {
        1 => 3 + n,
        -1 => 3 - n,
        _ => n,
    }
    .clamp(1, 7);
    Some(match size {
        1 => Kw::XSmall,
        2 => Kw::Small,
        3 => Kw::Medium,
        4 => Kw::Large,
        5 => Kw::XLarge,
        6 => Kw::XxLarge,
        _ => Kw::XxxLarge,
    })
}

/// Leading ASCII digits (no whitespace or sign), capped at 2^24.
fn non_negative_integer_strict(t: &str) -> Option<u32> {
    if !t.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        return None;
    }
    non_negative_integer(t)
}

/// HTML "rules for parsing a legacy colour value" (the `bgcolor`/`color`/`text` algorithm,
/// which accepts junk such as `chucknorris`).
pub(crate) fn legacy_color(v: &str) -> Option<Rgba> {
    let t = v.trim_matches(|c: char| c.is_ascii_whitespace());
    if t.is_empty() || t.eq_ignore_ascii_case("transparent") {
        return None;
    }
    let mut buf = [0u8; 24];
    if let Some(lower) = lower_into(t, &mut buf) {
        if let Ok(i) = NAMED_COLORS.binary_search_by(|(n, _)| n.as_bytes().cmp(lower.as_bytes())) {
            return NAMED_COLORS.get(i).map(|(_, c)| *c);
        }
    }
    let hexv = |c: char| c.to_digit(16).map(|d| d as u8);
    let tb: Vec<char> = t.chars().take(4).collect();
    if tb.len() == 4 && tb[0] == '#' && t.chars().count() == 4 {
        if let (Some(r), Some(g), Some(b)) = (hexv(tb[1]), hexv(tb[2]), hexv(tb[3])) {
            return Some(Rgba::new(r * 17, g * 17, b * 17, 255));
        }
    }
    // Steps 6-9: non-BMP code points become "00", keep 128 characters, drop a leading '#',
    // other non-hex characters become '0'.
    let mut s: Vec<u8> = Vec::with_capacity(128);
    for c in t.chars() {
        if s.len() >= 128 {
            break;
        }
        if (c as u32) > 0xFFFF {
            s.push(b'0');
            if s.len() < 128 {
                s.push(b'0');
            }
        } else {
            s.push(if c.is_ascii_hexdigit() { c as u8 } else { b'0' });
        }
    }
    if t.starts_with('#') && !s.is_empty() {
        s.remove(0);
    }
    while s.is_empty() || s.len() % 3 != 0 {
        s.push(b'0');
    }
    let mut len = s.len() / 3;
    let mut parts: [&[u8]; 3] = [&s[..len], &s[len..2 * len], &s[2 * len..]];
    if len > 8 {
        for p in parts.iter_mut() {
            *p = &p[len - 8..];
        }
        len = 8;
    }
    while len > 2 && parts.iter().all(|p| p.first() == Some(&b'0')) {
        for p in parts.iter_mut() {
            *p = &p[1..];
        }
        len -= 1;
    }
    let ch = |p: &[u8]| -> u8 {
        let p = &p[..p.len().min(2)];
        p.iter().fold(0u8, |acc, &d| {
            acc.wrapping_mul(16).wrapping_add(hex_digit(d))
        })
    };
    Some(Rgba::new(ch(parts[0]), ch(parts[1]), ch(parts[2]), 255))
}

fn hex_digit(d: u8) -> u8 {
    match d {
        b'0'..=b'9' => d - b'0',
        b'a'..=b'f' => d - b'a' + 10,
        b'A'..=b'F' => d - b'A' + 10,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_colors() {
        assert_eq!(legacy_color("red"), Some(Rgba::new(255, 0, 0, 255)));
        assert_eq!(legacy_color(" #FFCC00 "), Some(Rgba::new(255, 204, 0, 255)));
        assert_eq!(legacy_color("#fc0"), Some(Rgba::new(255, 204, 0, 255)));
        assert_eq!(legacy_color("FFCC00"), Some(Rgba::new(255, 204, 0, 255)));
        // The well-known junk cases.
        assert_eq!(
            legacy_color("chucknorris"),
            Some(Rgba::new(0xC0, 0, 0, 255))
        );
        assert_eq!(
            legacy_color("ninjaturtle"),
            Some(Rgba::new(0, 0xA0, 0, 255))
        );
        assert_eq!(legacy_color("crap"), Some(Rgba::new(0xC0, 0xA0, 0, 255)));
        assert_eq!(legacy_color("transparent"), None);
        assert_eq!(legacy_color(""), None);
        assert_eq!(legacy_color("   "), None);
        // Long and non-BMP input is bounded and does not panic.
        let long = "1234567890abcdef".repeat(10_000);
        assert!(legacy_color(&long).is_some());
        assert!(legacy_color("#\u{1F600}\u{1F600}").is_some());
        assert!(legacy_color("#").is_some());
    }

    #[test]
    fn dimensions_and_integers() {
        assert_eq!(dimension("100"), Some(Dim::Px(100.0)));
        assert_eq!(dimension(" 95%"), Some(Dim::Percent(95.0)));
        assert_eq!(dimension("1.5em"), Some(Dim::Px(1.5)));
        assert_eq!(dimension("x"), None);
        assert_eq!(non_zero_dimension("0"), None);
        assert_eq!(non_zero_dimension("0%"), None);
        assert_eq!(dimension(&"9".repeat(100_000)), Some(Dim::Px(MAX_PX)));
        assert_eq!(non_negative_integer(" +6"), Some(6));
        assert_eq!(non_negative_integer("-1"), None);
        assert_eq!(non_negative_integer("99999999999999"), Some(1 << 24));
    }

    #[test]
    fn legacy_font_sizes() {
        assert_eq!(legacy_font_size("2"), Some(Kw::Small));
        assert_eq!(legacy_font_size("-1"), Some(Kw::Small));
        assert_eq!(legacy_font_size("+1"), Some(Kw::Large));
        assert_eq!(legacy_font_size("+10"), Some(Kw::XxxLarge));
        assert_eq!(legacy_font_size("0"), Some(Kw::XSmall));
        assert_eq!(legacy_font_size("x"), None);
        assert_eq!(legacy_font_size("+"), None);
    }
}
