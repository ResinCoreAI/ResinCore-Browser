//! Test implementations of the adapters, for tests, fuzzing and benchmarks until WP-I wires
//! the real `resincore-css` / `resincore-text`.
//!
//! - [`MonoShaper`]: every character advances a fixed fraction of the font size (default
//!   0.5 em); Thai characters (U+0E00–U+0E7F) use a second, taller "Thai" font (`FontId(1)`,
//!   ascent 1 em, descent 0.5 em) so line-height behavior with fallback fonts is testable.
//!   Kana, CJK ideographs and Hangul (U+3040–U+9FFF, U+AC00–U+D7AF) use a third "CJK" font
//!   (`FontId(2)`, ascent 1 em, descent 0.25 em) whose ascent/descent split differs from the
//!   Latin font's.
//!   Thai combining marks and zero-width characters advance 0.
//! - [`SimpleBreaker`]: breaks after runs of spaces, after ZWSP, around U+FFFC, and (for
//!   `word-break: break-all` / `line-break: anywhere`) between any two characters. U+2060
//!   suppresses breaks next to it. No dictionary: tests mark Thai word boundaries with ZWSP.
//! - [`FixtureStyles`]: a [`StyleSource`] computing [`LayoutStyle`] from a tiny UA sheet plus
//!   each element's `style=""` attribute (a small declaration parser, inheritance per CSS).
//!   UA defaults: block-level tags are `display: block`, `li` is `list-item`, `head`,
//!   `script`, `style`, `title`, `meta`, `link`, `template` are `none`; `ul`/`ol` have
//!   `padding-left: 40px`; no default margins (not even on `body`).

use std::collections::HashMap;

use resincore_common::{Atom, atoms};
use resincore_dom::{Document, Namespace, NodeId, NodeKind, NodeRef};

use crate::FontQuery;
use crate::geom::PX;
use crate::style::{
    BorderStyle, BoxSizing, Clear, Display, Float, LayoutStyle, Length, LineBreakStrictness,
    LineHeight, ListStyleType, Overflow, OverflowWrap, Position, Rgba, StyleId, StyleSource,
    TextAlign, Visibility, WhiteSpace, WordBreak,
};
use crate::text::{
    BreakKind, FontId, FontMetrics, GlyphRun, LineBreakOptions, LineBreaker, Shaper,
};

/// Latin test font.
pub const LATIN: FontId = FontId(0);
/// Thai test font (taller metrics).
pub const THAI: FontId = FontId(1);
/// CJK test font (taller ascent than the Latin font, same descent).
pub const CJK: FontId = FontId(2);

/// Fixed-advance shaper (see the module docs).
#[derive(Clone, Copy, Debug)]
pub struct MonoShaper {
    /// Advance of every non-zero-width character, in 1/64 em (`32` = 0.5 em).
    pub advance_em64: i32,
}

impl Default for MonoShaper {
    fn default() -> Self {
        Self { advance_em64: 32 }
    }
}

/// Thai characters that attach to the previous base and advance 0.
pub fn is_thai_mark(c: char) -> bool {
    matches!(c, '\u{0E31}' | '\u{0E34}'..='\u{0E3A}' | '\u{0E47}'..='\u{0E4E}')
}

fn is_zero_width(c: char) -> bool {
    matches!(
        c,
        '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{2060}' | '\u{FEFF}' | '\u{00AD}'
    )
}

fn is_thai(c: char) -> bool {
    ('\u{0E00}'..='\u{0E7F}').contains(&c)
}

fn is_cjk(c: char) -> bool {
    ('\u{3040}'..='\u{9FFF}').contains(&c) || ('\u{AC00}'..='\u{D7AF}').contains(&c)
}

impl Shaper for MonoShaper {
    fn primary_font(&self, _font: &FontQuery) -> FontId {
        LATIN
    }

    fn split_fonts(&self, text: &str, _font: &FontQuery, out: &mut Vec<(u32, FontId)>) {
        let mut cur: Option<FontId> = None;
        for (i, c) in text.char_indices() {
            let f = if is_thai(c) {
                THAI
            } else if is_cjk(c) {
                CJK
            } else if is_zero_width(c) || is_thai_mark(c) {
                cur.unwrap_or(LATIN)
            } else {
                LATIN
            };
            if let Some(cf) = cur {
                if cf != f {
                    out.push((i as u32, cf));
                }
            }
            cur = Some(f);
        }
        out.push((text.len() as u32, cur.unwrap_or(LATIN)));
    }

    fn metrics(&self, font: FontId, size: i32) -> FontMetrics {
        if font == THAI {
            FontMetrics {
                ascent: size,
                descent: size / 2,
                line_gap: 0,
                underline_offset: size / 8,
                underline_thickness: size / 16,
                strikeout_offset: size * 3 / 8,
            }
        } else if font == CJK {
            FontMetrics {
                ascent: size,
                descent: size / 4,
                line_gap: 0,
                underline_offset: size / 8,
                underline_thickness: size / 16,
                strikeout_offset: size * 3 / 8,
            }
        } else {
            FontMetrics {
                ascent: size * 3 / 4,
                descent: size / 4,
                line_gap: 0,
                underline_offset: size / 8,
                underline_thickness: size / 16,
                strikeout_offset: size / 4,
            }
        }
    }

    fn shape(&self, text: &str, _font: FontId, size: i32, out: &mut GlyphRun) {
        out.clear();
        let adv = crate::geom::mul_div(size, self.advance_em64, 64);
        let mut base = 0u32;
        for (i, c) in text.char_indices() {
            let mark = is_thai_mark(c);
            if !mark {
                base = i as u32;
            }
            out.glyphs.push((u32::from(c) & 0xFFFF) as u16);
            out.advances
                .push(if mark || is_zero_width(c) { 0 } else { adv });
            out.offsets.push((0, if mark { -size / 4 } else { 0 }));
            out.clusters.push(if mark { base } else { i as u32 });
        }
    }
}

/// Break-opportunity finder for tests (see the module docs).
#[derive(Clone, Copy, Debug, Default)]
pub struct SimpleBreaker;

impl LineBreaker for SimpleBreaker {
    fn line_breaks(&self, text: &str, opts: &LineBreakOptions, out: &mut Vec<(u32, BreakKind)>) {
        let any = opts.word_break == WordBreak::BreakAll
            || opts.line_break == LineBreakStrictness::Anywhere;
        let mut prev: Option<char> = None;
        for (i, c) in text.char_indices() {
            if let Some(p) = prev {
                let i = i as u32;
                let space = |x: char| x == ' ' || x == '\t';
                if p == '\n' {
                    out.push((i, BreakKind::Mandatory));
                } else if p == '\u{2060}' || c == '\u{2060}' {
                    // word joiner: never
                } else if (space(p) && !space(c))
                    || p == '\u{200B}'
                    || ((p == '\u{FFFC}' || c == '\u{FFFC}') && !space(c))
                    || (any && !space(c) && !is_thai_mark(c) && !is_zero_width(c))
                {
                    out.push((i, BreakKind::Allowed));
                }
            }
            prev = Some(c);
        }
        if !text.is_empty() {
            out.push((text.len() as u32, BreakKind::Mandatory));
        }
    }
}

/// A [`StyleSource`] for tests (see the module docs).
#[derive(Clone, Debug, Default)]
pub struct FixtureStyles {
    node_style: HashMap<NodeId, u32>,
    styles: Vec<LayoutStyle>,
}

impl FixtureStyles {
    /// Compute the style of every element of `doc` (iterative, document order).
    pub fn new(doc: &Document) -> Self {
        let mut me = FixtureStyles::default();
        let mut intern: HashMap<LayoutStyle, u32> = HashMap::new();
        let mut computed: HashMap<NodeId, LayoutStyle> = HashMap::new();
        let Some(root) = doc.get(doc.root()) else {
            return me;
        };
        for node in root.descendants() {
            if node.kind() != NodeKind::Element {
                continue;
            }
            let parent = node
                .parent()
                .and_then(|p| computed.get(&p.id()).copied())
                .unwrap_or_default();
            let style = compute(node, &parent);
            computed.insert(node.id(), style);
            let next = me.styles.len() as u32;
            let id = *intern.entry(style).or_insert(next);
            if id == next {
                me.styles.push(style);
            }
            me.node_style.insert(node.id(), id);
        }
        me
    }

    /// The computed style of `node`.
    pub fn get(&self, node: NodeId) -> Option<&LayoutStyle> {
        self.node_style
            .get(&node)
            .and_then(|&i| self.styles.get(i as usize))
    }

    /// Number of distinct styles.
    pub fn group_count(&self) -> usize {
        self.styles.len()
    }
}

impl StyleSource for FixtureStyles {
    fn style_id(&self, node: NodeId) -> Option<StyleId> {
        self.node_style.get(&node).map(|&i| StyleId(i))
    }

    fn layout_style(&self, id: StyleId) -> Option<LayoutStyle> {
        self.styles.get(id.0 as usize).copied()
    }
}

fn inherit(parent: &LayoutStyle) -> LayoutStyle {
    LayoutStyle {
        display: Display::Inline,
        ..parent.anonymous_child()
    }
}

fn tag_is(node: NodeRef<'_>, list: &[Atom]) -> bool {
    node.namespace() == Namespace::Html && list.contains(&node.name())
}

fn compute(node: NodeRef<'_>, parent: &LayoutStyle) -> LayoutStyle {
    let mut s = inherit(parent);
    use atoms as a;
    if tag_is(
        node,
        &[
            a::HEAD,
            a::SCRIPT,
            a::STYLE,
            a::TITLE,
            a::META,
            a::LINK,
            a::TEMPLATE,
        ],
    ) {
        s.display = Display::None;
    } else if tag_is(node, &[a::LI]) {
        s.display = Display::ListItem;
    } else if tag_is(
        node,
        &[
            a::HTML,
            a::BODY,
            a::DIV,
            a::P,
            a::H1,
            a::H2,
            a::UL,
            a::OL,
            a::SECTION,
            a::PRE,
            a::TABLE,
            a::TR,
            a::TD,
            a::TH,
            a::CENTER,
            a::LISTING,
            a::XMP,
            a::PLAINTEXT,
        ],
    ) || matches!(
        node.local_name(),
        "h3" | "h4"
            | "h5"
            | "h6"
            | "article"
            | "header"
            | "footer"
            | "nav"
            | "main"
            | "aside"
            | "blockquote"
            | "tbody"
            | "thead"
            | "tfoot"
            | "form"
            | "dl"
            | "dt"
            | "dd"
            | "figure"
            | "hr"
            | "address"
            | "caption"
            | "fieldset"
    ) && node.namespace() == Namespace::Html
    {
        s.display = Display::Block;
    }
    if tag_is(node, &[a::UL]) {
        s.padding[3] = Length::px(40);
        s.list_style_type = ListStyleType::Disc;
    }
    if tag_is(node, &[a::OL]) {
        s.padding[3] = Length::px(40);
        s.list_style_type = ListStyleType::Decimal;
    }
    if tag_is(node, &[a::B, a::STRONG]) {
        s.font.weight = 700;
    }
    if tag_is(node, &[a::I, a::EM]) {
        s.font.italic = true;
    }
    if tag_is(node, &[a::U, a::INS]) {
        s.text_decoration.underline = true;
    }
    if tag_is(node, &[a::S, a::STRIKE, a::DEL]) {
        s.text_decoration.line_through = true;
    }
    if tag_is(node, &[a::CENTER]) {
        s.text_align = TextAlign::Center;
    }
    if tag_is(node, &[a::PRE, a::LISTING, a::XMP, a::PLAINTEXT]) {
        s.white_space = WhiteSpace::Pre;
    }
    if let Some(decls) = node.attr(a::STYLE) {
        apply_declarations(&mut s, parent, decls);
    }
    s
}

/// Apply a `style` attribute (`name: value; …`) to `s`. Unknown or invalid declarations are
/// ignored. `font-size` is applied first so `em` lengths use the new size.
pub fn apply_declarations(s: &mut LayoutStyle, parent: &LayoutStyle, decls: &str) {
    let pairs: Vec<(String, String)> = decls
        .split(';')
        .filter_map(|d| {
            let (n, v) = d.split_once(':')?;
            Some((n.trim().to_ascii_lowercase(), v.trim().to_ascii_lowercase()))
        })
        .collect();
    for (n, v) in &pairs {
        if n == "font-size" {
            if let Some(px) = font_size(v, parent.font.size) {
                s.font.size = px;
            }
        }
    }
    for (n, v) in &pairs {
        apply_one(s, parent, n, v);
    }
}

fn font_size(v: &str, parent: i32) -> Option<i32> {
    match length(v, parent)? {
        Length::Px(p) => Some(p.max(0)),
        Length::Percent(p) => Some(crate::geom::mul_div(parent, p, 6400).max(0)),
        Length::Calc(v, p) => {
            Some(crate::geom::add(v, crate::geom::mul_div(parent, p, 6400)).max(0))
        }
        Length::Auto => None,
    }
}

/// Parse a length: `10px`, `1.5em`, `50%`, `0`, `auto`, `none`.
fn length(v: &str, em: i32) -> Option<Length> {
    let v = v.trim();
    if v == "auto" || v == "none" {
        return Some(Length::Auto);
    }
    let num = |t: &str| -> Option<f64> { t.trim().parse::<f64>().ok().filter(|x| x.is_finite()) };
    let to = |x: f64| -> i32 { (x.clamp(-1e9, 1e9) * 64.0).round() as i32 };
    if let Some(n) = v.strip_suffix("px") {
        return Some(Length::Px(to(num(n)?)));
    }
    if let Some(n) = v.strip_suffix("em") {
        return Some(Length::Px(to(num(n)? * f64::from(em) / 64.0)));
    }
    if let Some(n) = v.strip_suffix('%') {
        return Some(Length::Percent(to(num(n)?)));
    }
    let n = num(v)?;
    (n == 0.0).then_some(Length::Px(0))
}

/// A `column-count` value: a positive integer (`auto` = 0).
fn column_count(v: &str) -> Option<u32> {
    if v == "auto" {
        return Some(0);
    }
    v.parse::<u32>()
        .ok()
        .filter(|&n| n >= 1)
        .map(|n| n.min(crate::multicol::MAX_COLUMNS))
}

fn color(v: &str) -> Option<Rgba> {
    let v = v.trim();
    if let Some(hex) = v.strip_prefix('#') {
        let d = |i: usize, n: usize| u8::from_str_radix(hex.get(i..i + n)?, 16).ok();
        return match hex.len() {
            3 => Some(Rgba::new(d(0, 1)? * 17, d(1, 1)? * 17, d(2, 1)? * 17, 255)),
            6 => Some(Rgba::new(d(0, 2)?, d(2, 2)?, d(4, 2)?, 255)),
            _ => None,
        };
    }
    Some(match v {
        "black" => Rgba::new(0, 0, 0, 255),
        "white" => Rgba::new(255, 255, 255, 255),
        "red" => Rgba::new(255, 0, 0, 255),
        "green" => Rgba::new(0, 128, 0, 255),
        "lime" => Rgba::new(0, 255, 0, 255),
        "blue" => Rgba::new(0, 0, 255, 255),
        "yellow" => Rgba::new(255, 255, 0, 255),
        "gray" | "grey" => Rgba::new(128, 128, 128, 255),
        "silver" => Rgba::new(192, 192, 192, 255),
        "orange" => Rgba::new(255, 165, 0, 255),
        "purple" => Rgba::new(128, 0, 128, 255),
        "transparent" => Rgba::TRANSPARENT,
        _ => return None,
    })
}

fn border_style(v: &str) -> Option<BorderStyle> {
    Some(match v {
        "none" => BorderStyle::None,
        "hidden" => BorderStyle::Hidden,
        "solid" => BorderStyle::Solid,
        "dashed" | "dotted" | "double" | "groove" | "ridge" | "inset" | "outset" => {
            BorderStyle::Other
        }
        _ => return None,
    })
}

/// Expand a 1–4 value box shorthand into `[top, right, bottom, left]`.
fn four<T: Copy>(vals: &[T]) -> Option<[T; 4]> {
    Some(match *vals {
        [a] => [a, a, a, a],
        [a, b] => [a, b, a, b],
        [a, b, c] => [a, b, c, b],
        [a, b, c, d] => [a, b, c, d],
        _ => return None,
    })
}

fn side(n: &str) -> Option<usize> {
    Some(match n {
        "top" => 0,
        "right" => 1,
        "bottom" => 2,
        "left" => 3,
        _ => return None,
    })
}

fn apply_border(s: &mut LayoutStyle, sides: &[usize], v: &str, em: i32) {
    for tok in v.split_whitespace() {
        if let Some(bs) = border_style(tok) {
            for &i in sides {
                s.border_style[i] = bs;
            }
        } else if let Some(Length::Px(w)) = length(tok, em) {
            for &i in sides {
                s.border_width[i] = w.max(0);
            }
        } else if let Some(c) = color(tok) {
            for &i in sides {
                s.border_color[i] = c;
            }
        } else {
            let w = match tok {
                "thin" => 1,
                "medium" => 3,
                "thick" => 5,
                _ => continue,
            };
            for &i in sides {
                s.border_width[i] = w * PX;
            }
        }
    }
}

fn apply_one(s: &mut LayoutStyle, parent: &LayoutStyle, n: &str, v: &str) {
    let em = s.font.size;
    let len = |v: &str| length(v, em);
    let lens = |v: &str| -> Option<[Length; 4]> {
        let parts: Option<Vec<Length>> = v.split_whitespace().map(|t| length(t, em)).collect();
        four(&parts?)
    };
    match n {
        "display" => {
            s.display = match v {
                "none" => Display::None,
                "inline" => Display::Inline,
                "inline-block" | "inline-flex" => Display::InlineBlock,
                "list-item" => Display::ListItem,
                _ => Display::Block,
            };
            s.display_inside = match v {
                "flex" | "inline-flex" => crate::style::DisplayInside::Flex,
                _ => crate::style::DisplayInside::Flow,
            };
        }
        "position" => {
            s.position = match v {
                "relative" => Position::Relative,
                "absolute" => Position::Absolute,
                "fixed" => Position::Fixed,
                _ => Position::Static,
            }
        }
        "float" => {
            s.float = match v {
                "left" => Float::Left,
                "right" => Float::Right,
                _ => Float::None,
            }
        }
        "clear" => {
            s.clear = match v {
                "left" => Clear::Left,
                "right" => Clear::Right,
                "both" => Clear::Both,
                _ => Clear::None,
            }
        }
        "top" | "right" | "bottom" | "left" => {
            if let (Some(i), Some(l)) = (side(n), len(v)) {
                s.inset[i] = l;
            }
        }
        "width" => s.width = len(v).unwrap_or(s.width),
        "height" => s.height = len(v).unwrap_or(s.height),
        "min-width" => s.min_width = len(v).unwrap_or(s.min_width),
        "min-height" => s.min_height = len(v).unwrap_or(s.min_height),
        "max-width" => s.max_width = len(v).unwrap_or(s.max_width),
        "max-height" => s.max_height = len(v).unwrap_or(s.max_height),
        "margin" => {
            if let Some(m) = lens(v) {
                s.margin = m;
            }
        }
        "padding" => {
            if let Some(m) = lens(v) {
                s.padding = m;
            }
        }
        "border" => apply_border(s, &[0, 1, 2, 3], v, em),
        "border-width" => {
            let parts: Option<Vec<Length>> = v.split_whitespace().map(|t| length(t, em)).collect();
            if let Some(w) = parts.and_then(|p| four(&p)) {
                for (i, l) in w.iter().enumerate() {
                    if let Length::Px(p) = l {
                        s.border_width[i] = (*p).max(0);
                    }
                }
            }
        }
        "border-style" => {
            let parts: Option<Vec<BorderStyle>> = v.split_whitespace().map(border_style).collect();
            if let Some(w) = parts.and_then(|p| four(&p)) {
                s.border_style = w;
            }
        }
        "border-color" => {
            let parts: Option<Vec<Rgba>> = v.split_whitespace().map(color).collect();
            if let Some(w) = parts.and_then(|p| four(&p)) {
                s.border_color = w;
            }
        }
        "box-sizing" => {
            s.box_sizing = if v == "border-box" {
                BoxSizing::BorderBox
            } else {
                BoxSizing::ContentBox
            }
        }
        "color" => s.color = color(v).unwrap_or(s.color),
        "background-color" | "background" => {
            s.background_color = color(v).unwrap_or(s.background_color)
        }
        "font-size" => {}
        "font-weight" => {
            s.font.weight = match v {
                "bold" | "bolder" => 700,
                "normal" | "lighter" => 400,
                _ => v.parse::<u16>().unwrap_or(s.font.weight).clamp(1, 1000),
            }
        }
        "font-style" => s.font.italic = v == "italic" || v == "oblique",
        "font-family" => {
            s.font.family = v.bytes().fold(2166136261u32, |h, b| {
                (h ^ u32::from(b)).wrapping_mul(16777619)
            })
        }
        "line-height" => {
            s.line_height = if v == "normal" {
                LineHeight::Normal
            } else if let Ok(x) = v.parse::<f64>() {
                LineHeight::Number((x.clamp(0.0, 1000.0) * 64.0).round() as i32)
            } else {
                match len(v) {
                    Some(Length::Px(p)) => LineHeight::Px(p.max(0)),
                    Some(Length::Percent(p)) => {
                        LineHeight::Px(crate::geom::mul_div(em, p, 6400).max(0))
                    }
                    _ => s.line_height,
                }
            }
        }
        "text-align" => {
            s.text_align = match v {
                "right" | "end" => TextAlign::Right,
                "center" => TextAlign::Center,
                "justify" => TextAlign::Justify,
                _ => TextAlign::Left,
            }
        }
        "text-indent" => s.text_indent = len(v).unwrap_or(s.text_indent),
        "text-decoration" | "text-decoration-line" => {
            s.text_decoration.underline = v.contains("underline");
            s.text_decoration.line_through = v.contains("line-through");
        }
        "white-space" => {
            s.white_space = match v {
                "pre" => WhiteSpace::Pre,
                "nowrap" => WhiteSpace::Nowrap,
                "pre-wrap" => WhiteSpace::PreWrap,
                "pre-line" => WhiteSpace::PreLine,
                _ => WhiteSpace::Normal,
            }
        }
        "word-break" => {
            s.word_break = match v {
                "break-all" => WordBreak::BreakAll,
                "keep-all" => WordBreak::KeepAll,
                _ => WordBreak::Normal,
            }
        }
        "overflow-wrap" | "word-wrap" => {
            s.overflow_wrap = match v {
                "break-word" => OverflowWrap::BreakWord,
                "anywhere" => OverflowWrap::Anywhere,
                _ => OverflowWrap::Normal,
            }
        }
        "line-break" => {
            s.line_break = match v {
                "loose" => LineBreakStrictness::Loose,
                "normal" => LineBreakStrictness::Normal,
                "strict" => LineBreakStrictness::Strict,
                "anywhere" => LineBreakStrictness::Anywhere,
                _ => LineBreakStrictness::Auto,
            }
        }
        "list-style-type" | "list-style" => {
            s.list_style_type = match v.split_whitespace().next().unwrap_or("") {
                "none" => ListStyleType::None,
                "decimal" => ListStyleType::Decimal,
                "thai" => ListStyleType::Thai,
                "disc" | "circle" | "square" => ListStyleType::Disc,
                _ => s.list_style_type,
            }
        }
        "visibility" => {
            s.visibility = match v {
                "hidden" => Visibility::Hidden,
                "collapse" => Visibility::Collapse,
                _ => Visibility::Visible,
            }
        }
        "overflow" => {
            s.overflow = if v == "visible" {
                Overflow::Visible
            } else {
                Overflow::Hidden
            }
        }
        "column-gap" => {
            if let Some(l) = len(v) {
                s.column_gap = l;
            }
        }
        "column-count" => s.column_count = column_count(v).unwrap_or(s.column_count),
        "column-width" => {
            if let Some(l) = len(v) {
                s.column_width = match l {
                    Length::Px(p) => Some(p.max(0)),
                    _ => None,
                };
            }
        }
        "columns" => {
            let (mut count, mut width) = (0, None);
            for t in v.split_whitespace() {
                if let Some(c) = column_count(t) {
                    count = c;
                } else if let Some(Length::Px(p)) = len(t) {
                    width = Some(p.max(0));
                }
            }
            s.column_count = count;
            s.column_width = width;
        }
        "column-fill" => {
            s.column_fill = if v == "auto" {
                crate::style::ColumnFill::Auto
            } else {
                crate::style::ColumnFill::Balance
            }
        }
        _ => {
            if let Some(rest) = n.strip_prefix("margin-") {
                if let (Some(i), Some(l)) = (side(rest), len(v)) {
                    s.margin[i] = l;
                }
            } else if let Some(rest) = n.strip_prefix("padding-") {
                if let (Some(i), Some(l)) = (side(rest), len(v)) {
                    s.padding[i] = l;
                }
            } else if let Some(rest) = n.strip_prefix("border-") {
                let (sd, prop) = rest.split_once('-').unwrap_or((rest, ""));
                if let Some(i) = side(sd) {
                    match prop {
                        "" => apply_border(s, &[i], v, em),
                        "width" => {
                            if let Some(Length::Px(p)) = len(v) {
                                s.border_width[i] = p.max(0);
                            }
                        }
                        "style" => {
                            if let Some(bs) = border_style(v) {
                                s.border_style[i] = bs;
                            }
                        }
                        "color" => {
                            if let Some(c) = color(v) {
                                s.border_color[i] = c;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    let _ = parent;
}
