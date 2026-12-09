//! Declared values: parse one declaration (longhand, shorthand, custom property or a value
//! with `var()`) into [`Decl`] records.

use crate::color;
use crate::generated::{
    KEYWORD_LOOKUP, Kw, PROPERTY_LOOKUP, PropId, PropName, Sh, shorthand_longhands,
};
use crate::sheet::{Decl, Family, R32, SheetData, Target, Value, Wide};
use crate::syntax::{self, BlockKind, Item, Token};
use crate::values::{Rgba, Unit, lower_into};

/// Largest magnitude kept for a specified number (keeps later arithmetic finite).
const MAX_NUMBER: f64 = 1e30;

/// Resolve a property name (ASCII case-insensitive).
pub(crate) fn lookup_property(name: &str) -> Option<PropName> {
    let mut buf = [0u8; 32];
    let lower = lower_into(name, &mut buf)?;
    let i = PROPERTY_LOOKUP
        .binary_search_by(|(n, _)| n.as_bytes().cmp(lower.as_bytes()))
        .ok()?;
    PROPERTY_LOOKUP.get(i).map(|(_, p)| *p)
}

/// Resolve a keyword (ASCII case-insensitive).
pub(crate) fn lookup_keyword(name: &str) -> Option<Kw> {
    let mut buf = [0u8; 32];
    let lower = lower_into(name, &mut buf)?;
    let i = KEYWORD_LOOKUP
        .binary_search_by(|(n, _)| n.as_bytes().cmp(lower.as_bytes()))
        .ok()?;
    KEYWORD_LOOKUP.get(i).map(|(_, k)| *k)
}

/// `true` if any item in `s..e` (at any depth) is a `var(` function.
pub(crate) fn contains_var(items: &[Item], s: usize, e: usize) -> bool {
    items.get(s..e.min(items.len())).is_some_and(|sl| {
        sl.iter().any(|it| {
            matches!(it, Item::Block { kind: BlockKind::Function(n), .. } if n.eq_ignore_ascii_case("var"))
        })
    })
}

/// Trim whitespace siblings at both ends of `s..e`.
pub(crate) fn trim(items: &[Item], mut s: usize, mut e: usize) -> (usize, usize) {
    e = e.min(items.len());
    while s < e && items[s].is_ws() {
        s += 1;
    }
    // Whitespace at the end is always a top-level token (a block would end the range).
    while e > s && items[e - 1].is_ws() {
        // Only trim if items[e-1] is a sibling at this level: walk siblings to check.
        let last = syntax::siblings(items, s, e).last();
        if last == Some(e - 1) {
            e -= 1;
        } else {
            break;
        }
    }
    (s, e)
}

fn wide_keyword(items: &[Item], s: usize, e: usize) -> Option<Wide> {
    let toks: Vec<usize> = syntax::siblings(items, s, e)
        .filter(|&k| !items[k].is_ws())
        .collect();
    let [k] = toks.as_slice() else {
        return None;
    };
    match items.get(*k)? {
        Item::Token(Token::Ident(n)) => match lookup_keyword(n)? {
            Kw::Inherit => Some(Wide::Inherit),
            Kw::Initial => Some(Wide::Initial),
            Kw::Unset | Kw::Revert | Kw::RevertLayer => Some(Wide::Unset),
            _ => None,
        },
        _ => None,
    }
}

/// Parse a declaration and append its records to `data.decls`. Returns `false` (and appends
/// nothing) for an unknown property or an invalid value.
pub(crate) fn parse_declaration(
    data: &mut SheetData,
    name: &str,
    items: &[Item],
    s: usize,
    e: usize,
    important: bool,
) -> bool {
    if name.starts_with("--") {
        let (s, e) = trim(items, s, e);
        let name_r = data.push_str(name);
        let toks = data.push_items(items, s, e);
        data.decls.push(Decl {
            target: Target::Custom(name_r),
            important,
            value: Value::Tokens(toks),
        });
        return true;
    }
    let Some(prop) = lookup_property(name) else {
        return false;
    };
    let (s, e) = trim(items, s, e);
    if s >= e {
        return false;
    }
    let longhands: &[PropId] = match &prop {
        PropName::Long(p) => core::slice::from_ref(p),
        PropName::Short(sh) => shorthand_longhands(*sh),
    };
    if contains_var(items, s, e) {
        let toks = data.push_items(items, s, e);
        let shorthand = match prop {
            PropName::Long(_) => None,
            PropName::Short(sh) => Some(sh),
        };
        for &p in longhands {
            data.decls.push(Decl {
                target: Target::Prop(p),
                important,
                value: Value::Pending {
                    shorthand,
                    tokens: toks,
                },
            });
        }
        return true;
    }
    if let Some(w) = wide_keyword(items, s, e) {
        for &p in longhands {
            data.decls.push(Decl {
                target: Target::Prop(p),
                important,
                value: Value::Wide(w),
            });
        }
        return true;
    }
    let mut out: Vec<(PropId, Value)> = Vec::new();
    let ok = match prop {
        PropName::Long(p) => match parse_longhand(data, p, items, s, e) {
            Some(v) => {
                out.push((p, v));
                true
            }
            None => false,
        },
        PropName::Short(sh) => parse_shorthand(data, sh, items, s, e, &mut out),
    };
    if !ok {
        return false;
    }
    data.decls.extend(out.into_iter().map(|(p, v)| Decl {
        target: Target::Prop(p),
        important,
        value: v,
    }));
    true
}

/// Non-whitespace sibling indices of `s..e`.
fn comps(items: &[Item], s: usize, e: usize) -> Vec<usize> {
    syntax::siblings(items, s, e)
        .filter(|&k| !items[k].is_ws())
        .collect()
}

fn ident_kw(it: &Item) -> Option<Kw> {
    match it {
        Item::Token(Token::Ident(n)) => lookup_keyword(n),
        _ => None,
    }
}

fn clampf(v: f64) -> f32 {
    v.clamp(-MAX_NUMBER, MAX_NUMBER) as f32
}

/// A `<length>` (or `<length-percentage>` when `pct`) at `items[k]`, optionally non-negative:
/// a dimension, a percentage, `0`, or a math function (kept as items, see [`crate::calc`];
/// a negative result is clamped when the value is computed).
fn length(
    data: &mut SheetData,
    items: &[Item],
    k: usize,
    pct: bool,
    nonneg: bool,
) -> Option<Value> {
    if crate::calc::is_math(items, k) {
        return crate::calc::valid_length(items, k, pct)
            .then(|| Value::Calc(data.push_items(items, k, syntax::next_sibling(items, k))));
    }
    length_token(items.get(k)?, pct, nonneg)
}

/// A `<length>` (or `<length-percentage>` when `pct`) token, optionally non-negative.
fn length_token(it: &Item, pct: bool, nonneg: bool) -> Option<Value> {
    match it {
        Item::Token(Token::Dimension(n, u)) => {
            let unit = Unit::from_name(u)?;
            (!nonneg || n.value >= 0.0).then(|| Value::Len(clampf(n.value), unit))
        }
        Item::Token(Token::Percentage(n)) if pct => {
            (!nonneg || n.value >= 0.0).then(|| Value::Len(clampf(n.value), Unit::Percent))
        }
        Item::Token(Token::Number(n)) if n.value == 0.0 => Some(Value::Len(0.0, Unit::Px)),
        _ => None,
    }
}

fn kw_in(it: &Item, allowed: &[Kw]) -> Option<Value> {
    let k = ident_kw(it)?;
    allowed.contains(&k).then_some(Value::Kw(k))
}

const DISPLAY: &[Kw] = &[
    Kw::Block,
    Kw::Inline,
    Kw::InlineBlock,
    Kw::None,
    Kw::ListItem,
    Kw::Flex,
    Kw::InlineFlex,
    Kw::Grid,
    Kw::InlineGrid,
    Kw::Table,
    Kw::InlineTable,
    Kw::TableRow,
    Kw::TableCell,
    Kw::TableRowGroup,
    Kw::TableHeaderGroup,
    Kw::TableFooterGroup,
    Kw::TableColumn,
    Kw::TableColumnGroup,
    Kw::TableCaption,
    Kw::Contents,
    Kw::FlowRoot,
    Kw::Ruby,
    Kw::RubyText,
    Kw::RubyBase,
    Kw::RunIn,
];
const POSITION: &[Kw] = &[
    Kw::Static,
    Kw::Relative,
    Kw::Absolute,
    Kw::Fixed,
    Kw::Sticky,
];
const FLOAT: &[Kw] = &[
    Kw::None,
    Kw::Left,
    Kw::Right,
    Kw::InlineStart,
    Kw::InlineEnd,
];
const CLEAR: &[Kw] = &[
    Kw::None,
    Kw::Left,
    Kw::Right,
    Kw::Both,
    Kw::InlineStart,
    Kw::InlineEnd,
];
pub(crate) const BORDER_STYLE: &[Kw] = &[
    Kw::None,
    Kw::Hidden,
    Kw::Dotted,
    Kw::Dashed,
    Kw::Solid,
    Kw::Double,
    Kw::Groove,
    Kw::Ridge,
    Kw::Inset,
    Kw::Outset,
];
const BORDER_WIDTH_KW: &[Kw] = &[Kw::Thin, Kw::Medium, Kw::Thick];
const BOX_SIZING: &[Kw] = &[Kw::ContentBox, Kw::BorderBox];
const FONT_STYLE: &[Kw] = &[Kw::Normal, Kw::Italic, Kw::Oblique];
const FONT_WEIGHT_KW: &[Kw] = &[Kw::Normal, Kw::Bold, Kw::Bolder, Kw::Lighter];
const FONT_SIZE_KW: &[Kw] = &[
    Kw::XxSmall,
    Kw::XSmall,
    Kw::Small,
    Kw::Medium,
    Kw::Large,
    Kw::XLarge,
    Kw::XxLarge,
    Kw::XxxLarge,
    Kw::Smaller,
    Kw::Larger,
];
const TEXT_ALIGN: &[Kw] = &[
    Kw::Start,
    Kw::End,
    Kw::Left,
    Kw::Right,
    Kw::Center,
    Kw::Justify,
    Kw::MatchParent,
];
const WHITE_SPACE: &[Kw] = &[
    Kw::Normal,
    Kw::Pre,
    Kw::Nowrap,
    Kw::PreWrap,
    Kw::PreLine,
    Kw::BreakSpaces,
];
const WORD_BREAK: &[Kw] = &[Kw::Normal, Kw::BreakAll, Kw::KeepAll, Kw::BreakWord];
const OVERFLOW_WRAP: &[Kw] = &[Kw::Normal, Kw::BreakWord, Kw::Anywhere];
const TEXT_WRAP_STYLE: &[Kw] = &[Kw::Auto, Kw::Balance, Kw::Stable, Kw::Pretty];
const LINE_BREAK: &[Kw] = &[Kw::Auto, Kw::Loose, Kw::Normal, Kw::Strict, Kw::Anywhere];
pub(crate) const LIST_STYLE_TYPE: &[Kw] = &[
    Kw::Disc,
    Kw::Circle,
    Kw::Square,
    Kw::Decimal,
    Kw::DecimalLeadingZero,
    Kw::Thai,
    Kw::LowerAlpha,
    Kw::UpperAlpha,
    Kw::LowerLatin,
    Kw::UpperLatin,
    Kw::LowerRoman,
    Kw::UpperRoman,
    Kw::None,
];
const VISIBILITY: &[Kw] = &[Kw::Visible, Kw::Hidden, Kw::Collapse];
const OVERFLOW: &[Kw] = &[Kw::Visible, Kw::Hidden, Kw::Clip, Kw::Scroll, Kw::Auto];
const SIZE_KW: &[Kw] = &[Kw::Auto, Kw::MinContent, Kw::MaxContent, Kw::FitContent];
const VERTICAL_ALIGN: &[Kw] = &[
    Kw::Baseline,
    Kw::Sub,
    Kw::Super,
    Kw::TextTop,
    Kw::TextBottom,
    Kw::Middle,
    Kw::Top,
    Kw::Bottom,
];
const FLEX_DIRECTION: &[Kw] = &[Kw::Row, Kw::RowReverse, Kw::Column, Kw::ColumnReverse];
const FLEX_WRAP: &[Kw] = &[Kw::Nowrap, Kw::Wrap, Kw::WrapReverse];
const FLEX_BASIS_KW: &[Kw] = &[
    Kw::Auto,
    Kw::Content,
    Kw::MinContent,
    Kw::MaxContent,
    Kw::FitContent,
];
const JUSTIFY_CONTENT: &[Kw] = &[
    Kw::Normal,
    Kw::FlexStart,
    Kw::FlexEnd,
    Kw::Center,
    Kw::SpaceBetween,
    Kw::SpaceAround,
    Kw::SpaceEvenly,
    Kw::Stretch,
    Kw::Start,
    Kw::End,
    Kw::Left,
    Kw::Right,
];
const ALIGN_ITEMS: &[Kw] = &[
    Kw::Normal,
    Kw::Stretch,
    Kw::FlexStart,
    Kw::FlexEnd,
    Kw::Center,
    Kw::Baseline,
    Kw::Start,
    Kw::End,
    Kw::SelfStart,
    Kw::SelfEnd,
];
const ALIGN_CONTENT: &[Kw] = &[
    Kw::Normal,
    Kw::FlexStart,
    Kw::FlexEnd,
    Kw::Center,
    Kw::SpaceBetween,
    Kw::SpaceAround,
    Kw::SpaceEvenly,
    Kw::Stretch,
    Kw::Start,
    Kw::End,
    Kw::Baseline,
];
pub(crate) const CURSOR: &[Kw] = &[
    Kw::Auto,
    Kw::Default,
    Kw::None,
    Kw::ContextMenu,
    Kw::Help,
    Kw::Pointer,
    Kw::Progress,
    Kw::Wait,
    Kw::Cell,
    Kw::Crosshair,
    Kw::Text,
    Kw::VerticalText,
    Kw::Alias,
    Kw::Copy,
    Kw::Move,
    Kw::NoDrop,
    Kw::NotAllowed,
    Kw::Grab,
    Kw::Grabbing,
    Kw::AllScroll,
    Kw::ColResize,
    Kw::RowResize,
    Kw::NResize,
    Kw::EResize,
    Kw::SResize,
    Kw::WResize,
    Kw::NeResize,
    Kw::NwResize,
    Kw::SeResize,
    Kw::SwResize,
    Kw::EwResize,
    Kw::NsResize,
    Kw::NeswResize,
    Kw::NwseResize,
    Kw::ZoomIn,
    Kw::ZoomOut,
];
const MAX_SIZE_KW: &[Kw] = &[Kw::None, Kw::MinContent, Kw::MaxContent, Kw::FitContent];
const GENERIC_FAMILY: &[Kw] = &[
    Kw::Serif,
    Kw::SansSerif,
    Kw::Monospace,
    Kw::Cursive,
    Kw::Fantasy,
    Kw::SystemUi,
    Kw::UiSerif,
    Kw::UiSansSerif,
    Kw::UiMonospace,
    Kw::UiRounded,
    Kw::Math,
    Kw::Emoji,
    Kw::Fangsong,
];

/// A color value (`currentcolor` is `Kw::Currentcolor`).
fn color_value(items: &[Item], k: usize) -> Option<Value> {
    match color::parse_one(items, k)? {
        color::Color::CurrentColor => Some(Value::Kw(Kw::Currentcolor)),
        c => c.to_rgba().map(Value::Color),
    }
}

/// One component of a single-component longhand.
fn single(items: &[Item], s: usize, e: usize) -> Option<usize> {
    let c = comps(items, s, e);
    match c.as_slice() {
        [k] => Some(*k),
        _ => None,
    }
}

/// Parse a longhand value from `s..e` (already trimmed, no `var()`, not CSS-wide).
pub(crate) fn parse_longhand(
    data: &mut SheetData,
    p: PropId,
    items: &[Item],
    s: usize,
    e: usize,
) -> Option<Value> {
    use PropId as P;
    match p {
        P::FontFamily => return families(data, items, s, e),
        P::TextDecorationLine => return deco_lines(items, s, e),
        P::BorderSpacing => return border_spacing(items, s, e),
        P::AspectRatio => return aspect_ratio(items, s, e),
        P::Cursor => return cursor(items, s, e),
        P::ColorScheme => return color_scheme(items, s, e),
        P::GridTemplateColumns
        | P::GridTemplateRows
        | P::GridTemplateAreas
        | P::GridAutoColumns
        | P::GridAutoRows
        | P::GridAutoFlow
        | P::GridRowStart
        | P::GridRowEnd
        | P::GridColumnStart
        | P::GridColumnEnd => {
            return valid_grid(p, items, s, e).then(|| Value::Tokens(data.push_items(items, s, e)));
        }
        P::Transform | P::Translate | P::Rotate | P::Scale => {
            use crate::transform as t;
            let ok = match p {
                P::Transform => t::parse_transform(items, s, e, &grid_len_check).is_some(),
                P::Translate => t::parse_translate(items, s, e, &grid_len_check).is_some(),
                P::Rotate => t::parse_rotate(items, s, e).is_some(),
                _ => t::parse_scale(items, s, e).is_some(),
            };
            return ok.then(|| Value::Tokens(data.push_items(items, s, e)));
        }
        P::TransformOrigin | P::PerspectiveOrigin | P::Perspective => {
            use crate::transform as t;
            let ok = match p {
                P::Perspective => t::parse_perspective(items, s, e, &grid_len_check).is_some(),
                _ => {
                    let z = p == P::TransformOrigin;
                    t::parse_origin(items, s, e, &grid_len_check, z).is_some()
                }
            };
            return ok.then(|| Value::Tokens(data.push_items(items, s, e)));
        }
        P::BackgroundImage
        | P::BackgroundPosition
        | P::BackgroundSize
        | P::BackgroundRepeat
        | P::BackgroundOrigin
        | P::BackgroundClip
        | P::BoxShadow
        | P::BorderTopLeftRadius
        | P::BorderTopRightRadius
        | P::BorderBottomRightRadius
        | P::BorderBottomLeftRadius => {
            return valid_decor(p, items, s, e)
                .then(|| Value::Tokens(data.push_items(items, s, e)));
        }
        P::AlignItems | P::AlignSelf | P::AlignContent | P::JustifyItems | P::JustifySelf => {
            if let Some(v) = two_word_baseline(items, s, e) {
                return Some(v);
            }
        }
        p if crate::svgpaint::is_svg_prop(p) => {
            let mut probe = crate::svgpaint::SvgStyle::default();
            return crate::svgpaint::apply(&mut probe, p, items, s, e, &grid_len_check)
                .then(|| Value::Tokens(data.push_items(items, s, e)));
        }
        P::Content => {
            return crate::content::parse_content(items, s, e)
                .is_some()
                .then(|| Value::Tokens(data.push_items(items, s, e)));
        }
        P::CounterReset | P::CounterSet | P::CounterIncrement => {
            use crate::content::CounterProp;
            let prop = match p {
                P::CounterReset => CounterProp::Reset,
                P::CounterSet => CounterProp::Set,
                _ => CounterProp::Increment,
            };
            return crate::content::parse_counter_list(items, s, e, prop)
                .is_some()
                .then(|| Value::Tokens(data.push_items(items, s, e)));
        }
        p if crate::anim::is_motion_prop(p) => {
            return crate::anim::valid_longhand(p, items, s, e)
                .then(|| Value::Tokens(data.push_items(items, s, e)));
        }
        _ => {}
    }
    let k = single(items, s, e)?;
    let it = items.get(k)?;
    longhand_component(data, p, items, k, it)
}

/// Type check of a `<length-percentage>` inside a grid value: the sign of the length (the
/// actual value is computed later), or `None`.
fn grid_len_check(items: &[Item], k: usize) -> Option<crate::values::Length> {
    use crate::values::Length;
    if crate::calc::is_math(items, k) {
        return crate::calc::valid_length(items, k, true).then_some(Length::Px(0));
    }
    match length_token(items.get(k)?, true, false)? {
        Value::Len(v, _) => Some(Length::Px(if v < 0.0 { -1 } else { 0 })),
        _ => None,
    }
}

/// Which background longhand `p` is (one of the placement longhands).
pub(crate) fn bg_longhand(p: PropId) -> crate::decor::BgLonghand {
    use crate::decor::BgLonghand;
    match p {
        PropId::BackgroundPosition => BgLonghand::Position,
        PropId::BackgroundSize => BgLonghand::Size,
        PropId::BackgroundOrigin => BgLonghand::Origin,
        PropId::BackgroundClip => BgLonghand::Clip,
        _ => BgLonghand::Repeat,
    }
}

/// Type check of a color inside a decoration value.
fn color_check(items: &[Item], k: usize) -> Option<Rgba> {
    color::parse_one(items, k).map(|_| Rgba::TRANSPARENT)
}

/// `true` if `s..e` is a valid value of decoration longhand `p` (see [`crate::decor`]).
fn valid_decor(p: PropId, items: &[Item], s: usize, e: usize) -> bool {
    use crate::decor;
    use PropId as P;
    match p {
        P::BackgroundImage => {
            decor::parse_images(items, s, e, false, &grid_len_check, &color_check).is_some()
        }
        P::BackgroundPosition
        | P::BackgroundSize
        | P::BackgroundRepeat
        | P::BackgroundOrigin
        | P::BackgroundClip => {
            decor::parse_bg_longhand(bg_longhand(p), items, s, e, &grid_len_check).is_some()
        }
        P::BoxShadow => decor::parse_shadows(
            items,
            s,
            e,
            &grid_len_check,
            &color_check,
            Rgba::TRANSPARENT,
        )
        .is_some(),
        _ => decor::parse_radius(items, s, e, &grid_len_check).is_some(),
    }
}

/// `true` if `s..e` is a valid value of grid longhand `p` (see [`crate::grid`]).
fn valid_grid(p: PropId, items: &[Item], s: usize, e: usize) -> bool {
    use crate::grid;
    use PropId as P;
    match p {
        P::GridTemplateColumns | P::GridTemplateRows => {
            grid::parse_tracks(items, s, e, &grid_len_check).is_some()
        }
        P::GridTemplateAreas => grid::parse_areas(items, s, e).is_some(),
        P::GridAutoColumns | P::GridAutoRows => {
            grid::parse_auto_tracks(items, s, e, &grid_len_check).is_some()
        }
        P::GridAutoFlow => grid::parse_auto_flow(items, s, e).is_some(),
        _ => grid::parse_line(items, s, e).is_some(),
    }
}

/// Parse one component as a value of longhand `p` (used by shorthands too).
fn longhand_component(
    data: &mut SheetData,
    p: PropId,
    items: &[Item],
    k: usize,
    it: &Item,
) -> Option<Value> {
    use PropId as P;
    match p {
        P::Display => kw_in(it, DISPLAY),
        P::Position => kw_in(it, POSITION),
        P::Float => kw_in(it, FLOAT),
        P::Clear => kw_in(it, CLEAR),
        P::Top
        | P::Right
        | P::Bottom
        | P::Left
        | P::MarginTop
        | P::MarginRight
        | P::MarginBottom
        | P::MarginLeft => kw_in(it, &[Kw::Auto]).or_else(|| length(data, items, k, true, false)),
        P::Width | P::Height | P::MinWidth | P::MinHeight => {
            kw_in(it, SIZE_KW).or_else(|| length(data, items, k, true, true))
        }
        P::MaxWidth | P::MaxHeight => {
            kw_in(it, MAX_SIZE_KW).or_else(|| length(data, items, k, true, true))
        }
        P::PaddingTop | P::PaddingRight | P::PaddingBottom | P::PaddingLeft => {
            length(data, items, k, true, true)
        }
        P::BorderTopWidth | P::BorderRightWidth | P::BorderBottomWidth | P::BorderLeftWidth => {
            kw_in(it, BORDER_WIDTH_KW).or_else(|| length(data, items, k, false, true))
        }
        P::BorderTopStyle | P::BorderRightStyle | P::BorderBottomStyle | P::BorderLeftStyle => {
            kw_in(it, BORDER_STYLE)
        }
        P::BorderTopColor
        | P::BorderRightColor
        | P::BorderBottomColor
        | P::BorderLeftColor
        | P::Color
        | P::BackgroundColor => color_value(items, k),
        P::BoxSizing => kw_in(it, BOX_SIZING),
        P::FontSize => kw_in(it, FONT_SIZE_KW).or_else(|| length(data, items, k, true, true)),
        P::FontWeight => kw_in(it, FONT_WEIGHT_KW).or_else(|| match it {
            Item::Token(Token::Number(n)) if (1.0..=1000.0).contains(&n.value) => {
                Some(Value::Num(n.value as f32))
            }
            _ => None,
        }),
        P::FontStyle => kw_in(it, FONT_STYLE),
        P::LineHeight => kw_in(it, &[Kw::Normal])
            .or_else(|| match it {
                Item::Token(Token::Number(n)) if n.value >= 0.0 => {
                    Some(Value::Num(clampf(n.value)))
                }
                _ => None,
            })
            .or_else(|| length(data, items, k, true, true)),
        P::TextAlign => kw_in(it, TEXT_ALIGN),
        P::TextIndent => length(data, items, k, true, false),
        P::WhiteSpace => kw_in(it, WHITE_SPACE),
        P::TextTransform => kw_in(
            it,
            &[Kw::None, Kw::Uppercase, Kw::Lowercase, Kw::Capitalize],
        ),
        P::LetterSpacing => {
            kw_in(it, &[Kw::Normal]).or_else(|| length(data, items, k, false, false))
        }
        P::TextWrapStyle => kw_in(it, TEXT_WRAP_STYLE),
        P::WordBreak => kw_in(it, WORD_BREAK),
        P::OverflowWrap => kw_in(it, OVERFLOW_WRAP),
        P::LineBreak => kw_in(it, LINE_BREAK),
        P::ListStyleType => kw_in(it, LIST_STYLE_TYPE),
        P::Visibility => kw_in(it, VISIBILITY),
        P::OverflowX | P::OverflowY => kw_in(it, OVERFLOW),
        P::ZIndex => kw_in(it, &[Kw::Auto]).or_else(|| integer(it)),
        P::Order => integer(it),
        P::Opacity => match it {
            Item::Token(Token::Number(n)) => Some(Value::Num(clampf(n.value))),
            Item::Token(Token::Percentage(n)) => Some(Value::Num(clampf(n.value / 100.0))),
            _ => None,
        },
        P::VerticalAlign => {
            kw_in(it, VERTICAL_ALIGN).or_else(|| length(data, items, k, true, false))
        }
        P::TextDecorationColor => color_value(items, k),
        P::FlexDirection => kw_in(it, FLEX_DIRECTION),
        P::FlexWrap => kw_in(it, FLEX_WRAP),
        P::FlexGrow | P::FlexShrink => match it {
            Item::Token(Token::Number(n)) if n.value >= 0.0 => Some(Value::Num(clampf(n.value))),
            _ => None,
        },
        P::FlexBasis => kw_in(it, FLEX_BASIS_KW).or_else(|| length(data, items, k, true, true)),
        P::JustifyContent => kw_in(it, JUSTIFY_CONTENT),
        P::AlignItems => kw_in(it, ALIGN_ITEMS),
        P::AlignSelf => kw_in(it, &[Kw::Auto]).or_else(|| kw_in(it, ALIGN_ITEMS)),
        P::AlignContent => kw_in(it, ALIGN_CONTENT),
        P::RowGap | P::ColumnGap => {
            kw_in(it, &[Kw::Normal]).or_else(|| length(data, items, k, true, true))
        }
        P::BorderCollapse => kw_in(it, &[Kw::Separate, Kw::Collapse]),
        P::TableLayout => kw_in(it, &[Kw::Auto, Kw::Fixed]),
        P::ColumnCount => kw_in(it, &[Kw::Auto]).or_else(|| column_count(it)),
        P::ColumnWidth => kw_in(it, &[Kw::Auto]).or_else(|| length(data, items, k, false, true)),
        P::ColumnFill => kw_in(it, &[Kw::Balance, Kw::BalanceAll, Kw::Auto]),
        P::CaptionSide => kw_in(it, &[Kw::Top, Kw::Bottom]),
        P::EmptyCells => kw_in(it, &[Kw::Show, Kw::Hide]),
        P::PointerEvents => kw_in(it, &[Kw::Auto, Kw::None]),
        P::BackfaceVisibility => kw_in(it, &[Kw::Visible, Kw::Hidden]),
        P::JustifyItems => kw_in(it, ALIGN_ITEMS)
            .or_else(|| kw_in(it, &[Kw::Left, Kw::Right, Kw::SelfStart, Kw::SelfEnd])),
        P::JustifySelf => kw_in(it, &[Kw::Auto])
            .or_else(|| kw_in(it, ALIGN_ITEMS))
            .or_else(|| kw_in(it, &[Kw::Left, Kw::Right, Kw::SelfStart, Kw::SelfEnd])),
        P::FontFamily
        | P::TextDecorationLine
        | P::BorderSpacing
        | P::AspectRatio
        | P::Cursor
        | P::ColorScheme
        | P::GridTemplateColumns
        | P::GridTemplateRows
        | P::GridTemplateAreas
        | P::GridAutoColumns
        | P::GridAutoRows
        | P::GridAutoFlow
        | P::GridRowStart
        | P::GridRowEnd
        | P::GridColumnStart
        | P::GridColumnEnd
        | P::BackgroundImage
        | P::BackgroundPosition
        | P::BackgroundSize
        | P::BackgroundRepeat
        | P::BackgroundOrigin
        | P::BackgroundClip
        | P::BoxShadow
        | P::BorderTopLeftRadius
        | P::BorderTopRightRadius
        | P::BorderBottomRightRadius
        | P::BorderBottomLeftRadius
        | P::Transform
        | P::Translate
        | P::Rotate
        | P::Scale
        | P::TransformOrigin
        | P::Perspective
        | P::PerspectiveOrigin
        | P::AnimationName
        | P::AnimationDuration
        | P::AnimationTimingFunction
        | P::AnimationDelay
        | P::AnimationIterationCount
        | P::AnimationDirection
        | P::AnimationFillMode
        | P::AnimationPlayState
        | P::TransitionProperty
        | P::TransitionDuration
        | P::TransitionTimingFunction
        | P::TransitionDelay
        | P::Fill
        | P::FillOpacity
        | P::FillRule
        | P::Stroke
        | P::StrokeWidth
        | P::StrokeOpacity
        | P::StrokeLinecap
        | P::StrokeLinejoin
        | P::StrokeMiterlimit
        | P::Content
        | P::CounterReset
        | P::CounterSet
        | P::CounterIncrement => None,
    }
}

/// An `<integer>` (a number token with the integer flag), clamped to `i32`.
fn integer(it: &Item) -> Option<Value> {
    match it {
        Item::Token(Token::Number(n)) if n.is_integer => Some(Value::Int(
            n.value.clamp(i32::MIN as f64, i32::MAX as f64) as i32,
        )),
        _ => None,
    }
}

/// Copy `items[s..e]` onto `out`, rebasing block ends.
fn append_items(out: &mut Vec<Item>, items: &[Item], s: usize, e: usize) {
    let e = e.min(items.len());
    let off = out.len();
    if let Some(src) = items.get(s..e) {
        out.extend(src.iter().map(|it| match it {
            Item::Block { kind, end } => Item::Block {
                kind: kind.clone(),
                end: ((*end as usize).clamp(s, e) - s + off) as u32,
            },
            t => t.clone(),
        }));
    }
}

fn is_bracket(it: &Item) -> bool {
    matches!(
        it,
        Item::Block {
            kind: syntax::BlockKind::Bracket,
            ..
        }
    )
}

fn ident_item(name: &str) -> Item {
    Item::Token(Token::Ident(name.into()))
}

/// `grid-template` (CSS Grid 1 §7.4): `none`, `<rows> / <columns>`, or the areas form
/// `[ <line-names>? <string> <track-size>? <line-names>? ]+ [ / <explicit-track-list> ]?`.
/// Returns the values of rows, columns and areas.
fn grid_template(data: &mut SheetData, items: &[Item], s: usize, e: usize) -> Option<[Value; 3]> {
    use PropId as P;
    let c = comps(items, s, e);
    if let [k] = c.as_slice() {
        if matches!(ident_kw(&items[*k]), Some(Kw::None)) {
            let v = Value::Tokens(data.push_items(items, s, e));
            return Some([v, v, v]);
        }
    }
    let parts = crate::grid::slash_parts(items, s, e, 2)?;
    let has_string = c
        .iter()
        .any(|&k| matches!(items.get(k), Some(Item::Token(Token::String(_)))));
    if !has_string {
        let [(a, b), (c1, d)] = parts.as_slice() else {
            return None;
        };
        if !valid_grid(P::GridTemplateRows, items, *a, *b)
            || !valid_grid(P::GridTemplateColumns, items, *c1, *d)
        {
            return None;
        }
        return Some([
            Value::Tokens(data.push_items(items, *a, *b)),
            Value::Tokens(data.push_items(items, *c1, *d)),
            Value::Wide(Wide::Initial),
        ]);
    }
    let &(a, b) = parts.first()?;
    let pc = comps(items, a, b);
    let mut rows: Vec<Item> = Vec::new();
    let mut areas: Vec<Item> = Vec::new();
    let ws = Item::Token(Token::Whitespace);
    let copy = |out: &mut Vec<Item>, k: usize| {
        append_items(out, items, k, syntax::next_sibling(items, k).max(k + 1));
        out.push(Item::Token(Token::Whitespace));
    };
    let mut i = 0usize;
    while i < pc.len() {
        if is_bracket(&items[pc[i]]) {
            copy(&mut rows, pc[i]);
            i += 1;
        }
        let &k = pc.get(i)?;
        if !matches!(items[k], Item::Token(Token::String(_))) {
            return None;
        }
        copy(&mut areas, k);
        i += 1;
        match pc.get(i) {
            Some(&k2)
                if !is_bracket(&items[k2])
                    && !matches!(items[k2], Item::Token(Token::String(_))) =>
            {
                copy(&mut rows, k2);
                i += 1;
            }
            _ => {
                rows.push(ident_item("auto"));
                rows.push(ws.clone());
            }
        }
        if let Some(&k3) = pc.get(i) {
            if is_bracket(&items[k3]) {
                copy(&mut rows, k3);
                i += 1;
            }
        }
    }
    if crate::grid::parse_tracks(&rows, 0, rows.len(), &grid_len_check).is_none()
        || crate::grid::parse_areas(&areas, 0, areas.len()).is_none()
    {
        return None;
    }
    let cols = match parts.get(1) {
        Some(&(c1, d)) => {
            if !valid_grid(P::GridTemplateColumns, items, c1, d) {
                return None;
            }
            Value::Tokens(data.push_items(items, c1, d))
        }
        None => Value::Wide(Wide::Initial),
    };
    Some([
        Value::Tokens(data.push_items(&rows, 0, rows.len())),
        cols,
        Value::Tokens(data.push_items(&areas, 0, areas.len())),
    ])
}

/// `grid` (CSS Grid 1 §7.8): a `grid-template` value, or
/// `<rows> / [ auto-flow && dense? ] <auto-columns>?` or
/// `[ auto-flow && dense? ] <auto-rows>? / <columns>`. Every grid longhand it names is set.
fn grid_shorthand(
    data: &mut SheetData,
    items: &[Item],
    s: usize,
    e: usize,
    out: &mut Vec<(PropId, Value)>,
) -> bool {
    use PropId as P;
    let init = Value::Wide(Wide::Initial);
    if let Some([rows, cols, areas]) = grid_template(data, items, s, e) {
        out.push((P::GridTemplateRows, rows));
        out.push((P::GridTemplateColumns, cols));
        out.push((P::GridTemplateAreas, areas));
        out.push((P::GridAutoRows, init));
        out.push((P::GridAutoColumns, init));
        out.push((P::GridAutoFlow, init));
        return true;
    }
    let Some(parts) = crate::grid::slash_parts(items, s, e, 2) else {
        return false;
    };
    let [(a, b), (c1, d)] = parts.as_slice() else {
        return false;
    };
    // `[ auto-flow && dense? ] <sizes>?` over `x..y`: (dense, sizes range).
    let flow_side = |x: usize, y: usize| -> Option<(bool, Option<(usize, usize)>)> {
        let c = comps(items, x, y);
        let (mut flow, mut dense) = (false, false);
        let mut i = 0usize;
        while let Some(&k) = c.get(i) {
            let n = match &items[k] {
                Item::Token(Token::Ident(n)) => n.to_ascii_lowercase(),
                _ => break,
            };
            match n.as_str() {
                "auto-flow" if !flow => flow = true,
                "dense" if !dense => dense = true,
                _ => break,
            }
            i += 1;
        }
        if !flow {
            return None;
        }
        let sizes = c.get(i).map(|&k| (k, y));
        if let Some((p, q)) = sizes {
            crate::grid::parse_auto_tracks(items, p, q, &grid_len_check)?;
        }
        Some((dense, sizes))
    };
    let flow_value = |data: &mut SheetData, column: bool, dense: bool| {
        let mut v = vec![ident_item(if column { "column" } else { "row" })];
        if dense {
            v.push(Item::Token(Token::Whitespace));
            v.push(ident_item("dense"));
        }
        Value::Tokens(data.push_items(&v, 0, v.len()))
    };
    if let Some((dense, sizes)) = flow_side(*a, *b) {
        if !valid_grid(P::GridTemplateColumns, items, *c1, *d) {
            return false;
        }
        let auto_rows = match sizes {
            Some((p, q)) => Value::Tokens(data.push_items(items, p, q)),
            None => init,
        };
        out.push((P::GridTemplateRows, init));
        out.push((
            P::GridTemplateColumns,
            Value::Tokens(data.push_items(items, *c1, *d)),
        ));
        out.push((P::GridTemplateAreas, init));
        out.push((P::GridAutoRows, auto_rows));
        out.push((P::GridAutoColumns, init));
        let f = flow_value(data, false, dense);
        out.push((P::GridAutoFlow, f));
        return true;
    }
    if let Some((dense, sizes)) = flow_side(*c1, *d) {
        if !valid_grid(P::GridTemplateRows, items, *a, *b) {
            return false;
        }
        let auto_cols = match sizes {
            Some((p, q)) => Value::Tokens(data.push_items(items, p, q)),
            None => init,
        };
        out.push((
            P::GridTemplateRows,
            Value::Tokens(data.push_items(items, *a, *b)),
        ));
        out.push((P::GridTemplateColumns, init));
        out.push((P::GridTemplateAreas, init));
        out.push((P::GridAutoRows, init));
        out.push((P::GridAutoColumns, auto_cols));
        let f = flow_value(data, true, dense);
        out.push((P::GridAutoFlow, f));
        return true;
    }
    false
}

/// A `column-count` integer: positive (CSS Multi-column 1 §3.2).
fn column_count(it: &Item) -> Option<Value> {
    match integer(it)? {
        Value::Int(i) if i >= 1 => Some(Value::Int(i)),
        _ => None,
    }
}

/// `columns`: `<'column-width'> || <'column-count'>`, where `auto` fills a slot the other
/// component leaves (CSS Multi-column 1 §3.3).
fn columns_shorthand(
    data: &mut SheetData,
    items: &[Item],
    s: usize,
    e: usize,
    out: &mut Vec<(PropId, Value)>,
) -> bool {
    let c = comps(items, s, e);
    if c.is_empty() || c.len() > 2 {
        return false;
    }
    let (mut width, mut count) = (None, None);
    for k in c {
        let it = &items[k];
        if matches!(ident_kw(it), Some(Kw::Auto)) {
            continue;
        }
        // A positive integer is the count; a unitless 0 is a `column-width` length.
        if count.is_none() {
            if let Some(v) = column_count(it) {
                count = Some(v);
                continue;
            }
        }
        if width.is_none() {
            if let Some(v) = length(data, items, k, false, true) {
                width = Some(v);
                continue;
            }
        }
        return false;
    }
    out.push((PropId::ColumnWidth, width.unwrap_or(Value::Kw(Kw::Auto))));
    out.push((PropId::ColumnCount, count.unwrap_or(Value::Kw(Kw::Auto))));
    true
}

/// `first baseline` / `last baseline` (two identifiers) for the alignment properties.
fn two_word_baseline(items: &[Item], s: usize, e: usize) -> Option<Value> {
    let c = comps(items, s, e);
    let [a, b] = c.as_slice() else {
        return None;
    };
    if ident_kw(&items[*b]) != Some(Kw::Baseline) {
        return None;
    }
    match ident_kw(&items[*a])? {
        Kw::First => Some(Value::Kw(Kw::Baseline)),
        Kw::Last => Some(Value::Kw(Kw::LastBaseline)),
        _ => None,
    }
}

/// `border-spacing`: one or two non-negative lengths (no percentages).
fn border_spacing(items: &[Item], s: usize, e: usize) -> Option<Value> {
    let c = comps(items, s, e);
    let len = |k: usize| match length_token(&items[k], false, true)? {
        Value::Len(v, u) => Some((v, u)),
        _ => None,
    };
    match c.as_slice() {
        [a] => {
            let (v, u) = len(*a)?;
            Some(Value::Pair(v, u, v, u))
        }
        [a, b] => {
            let (v1, u1) = len(*a)?;
            let (v2, u2) = len(*b)?;
            Some(Value::Pair(v1, u1, v2, u2))
        }
        _ => None,
    }
}

/// `aspect-ratio: auto || <ratio>`, `<ratio> = <number [0,inf]> [ / <number [0,inf]> ]?`.
fn aspect_ratio(items: &[Item], s: usize, e: usize) -> Option<Value> {
    let c = comps(items, s, e);
    let num = |k: usize| match items.get(k)? {
        Item::Token(Token::Number(n)) if n.value >= 0.0 => Some(clampf(n.value)),
        _ => None,
    };
    let mut auto = false;
    let mut ratio: Option<(f32, f32)> = None;
    let mut i = 0;
    while let Some(&k) = c.get(i) {
        if ident_kw(&items[k]) == Some(Kw::Auto) && !auto {
            auto = true;
            i += 1;
            continue;
        }
        if ratio.is_some() {
            return None;
        }
        let w = num(k)?;
        i += 1;
        let h = if matches!(
            c.get(i).map(|&k| &items[k]),
            Some(Item::Token(Token::Delim('/')))
        ) {
            let h = num(*c.get(i + 1)?)?;
            i += 2;
            h
        } else {
            1.0
        };
        ratio = Some((w, h));
    }
    match ratio {
        Some((w, h)) => Some(Value::Ratio(w, h, auto)),
        None if auto => Some(Value::Kw(Kw::Auto)),
        None => None,
    }
}

/// `cursor: [ <url> [<x> <y>]? , ]* <keyword>`: images are skipped, the keyword is kept.
/// `color-scheme`: `normal | [ light | dark | <custom-ident> ]+ && only?` (CSS Color
/// Adjustment 1 §2), as an [`Value::Int`] of bits: 1 `light`, 2 `dark`, 4 `only`. Unknown
/// idents are allowed and ignored; `only` alone is invalid.
fn color_scheme(items: &[Item], s: usize, e: usize) -> Option<Value> {
    let c = comps(items, s, e);
    let mut bits = 0i32;
    let mut names = 0usize;
    let mut only_at = None;
    for (i, &k) in c.iter().enumerate() {
        let Item::Token(Token::Ident(n)) = &items[k] else {
            return None;
        };
        if n.eq_ignore_ascii_case("normal") {
            if c.len() != 1 {
                return None;
            }
            return Some(Value::Int(0));
        }
        if n.eq_ignore_ascii_case("only") {
            if only_at.is_some() {
                return None;
            }
            only_at = Some(i);
            bits |= 4;
            continue;
        }
        if [
            "initial",
            "inherit",
            "unset",
            "revert",
            "revert-layer",
            "default",
        ]
        .iter()
        .any(|w| n.eq_ignore_ascii_case(w))
        {
            return None;
        }
        names += 1;
        if n.eq_ignore_ascii_case("light") {
            bits |= 1;
        } else if n.eq_ignore_ascii_case("dark") {
            bits |= 2;
        }
    }
    // `only` must come first or last, next to at least one scheme name.
    let only_ok = only_at.is_none_or(|i| i == 0 || i + 1 == c.len());
    (names > 0 && only_ok).then_some(Value::Int(bits))
}

fn cursor(items: &[Item], s: usize, e: usize) -> Option<Value> {
    let c = comps(items, s, e);
    let (&last, rest) = c.split_last()?;
    // Everything before the keyword must be `<url> <number>{0,2} ,` groups.
    let mut want_image = true;
    let mut numbers = 0;
    for &k in rest {
        match &items[k] {
            Item::Token(Token::Url(_)) if want_image => {
                want_image = false;
                numbers = 0;
            }
            Item::Block {
                kind: BlockKind::Function(n),
                ..
            } if want_image
                && (n.eq_ignore_ascii_case("url") || n.eq_ignore_ascii_case("image-set")) =>
            {
                want_image = false;
                numbers = 0;
            }
            Item::Token(Token::Number(_)) if !want_image && numbers < 2 => numbers += 1,
            Item::Token(Token::Comma) if !want_image && numbers != 1 => want_image = true,
            _ => return None,
        }
    }
    if !want_image {
        return None;
    }
    kw_in(&items[last], CURSOR)
}

fn deco_flag(k: Kw) -> Option<u8> {
    Some(match k {
        Kw::Underline => 1,
        Kw::Overline => 2,
        Kw::LineThrough => 4,
        Kw::Blink => 8,
        _ => return None,
    })
}

fn deco_lines(items: &[Item], s: usize, e: usize) -> Option<Value> {
    let c = comps(items, s, e);
    if let [k] = c.as_slice() {
        if ident_kw(&items[*k]) == Some(Kw::None) {
            return Some(Value::Deco(0));
        }
    }
    let mut flags = 0u8;
    for k in c {
        let f = deco_flag(ident_kw(&items[k])?)?;
        if flags & f != 0 {
            return None;
        }
        flags |= f;
    }
    (flags != 0).then_some(Value::Deco(flags))
}

/// `font-family`: comma-separated strings or identifier sequences.
fn families(data: &mut SheetData, items: &[Item], s: usize, e: usize) -> Option<Value> {
    let mut fams: Vec<Family> = Vec::new();
    let mut cur: Vec<usize> = Vec::new();
    let sibs: Vec<usize> = syntax::siblings(items, s, e).collect();
    let mut push = |cur: &mut Vec<usize>, data: &mut SheetData| -> Option<()> {
        let toks: Vec<usize> = cur.iter().copied().filter(|&k| !items[k].is_ws()).collect();
        cur.clear();
        match toks.as_slice() {
            [] => None,
            [k] => match &items[*k] {
                Item::Token(Token::String(st)) => {
                    let r = data.push_str(st);
                    fams.push(Family::Named(r));
                    Some(())
                }
                Item::Token(Token::Ident(n)) => {
                    match lookup_keyword(n) {
                        Some(g) if GENERIC_FAMILY.contains(&g) => fams.push(Family::Generic(g)),
                        Some(Kw::Inherit | Kw::Initial | Kw::Unset | Kw::Revert)
                        | Some(Kw::RevertLayer) => return None,
                        _ if n.eq_ignore_ascii_case("default") => return None,
                        _ => {
                            let r = data.push_str(n);
                            fams.push(Family::Named(r));
                        }
                    }
                    Some(())
                }
                _ => None,
            },
            many => {
                let mut name = String::new();
                for &k in many {
                    let Item::Token(Token::Ident(n)) = &items[k] else {
                        return None;
                    };
                    if !name.is_empty() {
                        name.push(' ');
                    }
                    name.push_str(n);
                }
                let r = data.push_str(&name);
                fams.push(Family::Named(r));
                Some(())
            }
        }
    };
    for k in sibs {
        if matches!(items[k], Item::Token(Token::Comma)) {
            push(&mut cur, data)?;
        } else {
            cur.push(k);
        }
    }
    push(&mut cur, data)?;
    let start = data.families.len() as u32;
    data.families.extend(fams);
    Some(Value::Families(R32::new(start, data.families.len() as u32)))
}

/// Expand `top [right [bottom [left]]]` onto four longhands.
fn box_values(
    data: &mut SheetData,
    items: &[Item],
    s: usize,
    e: usize,
    longs: &[PropId],
    out: &mut Vec<(PropId, Value)>,
) -> bool {
    let c = comps(items, s, e);
    if c.is_empty() || c.len() > 4 || longs.len() != 4 {
        return false;
    }
    let mut vals = Vec::new();
    for (n, &k) in c.iter().enumerate() {
        match longhand_component(data, longs[n], items, k, &items[k]) {
            Some(v) => vals.push(v),
            None => return false,
        }
    }
    let pick: [usize; 4] = match vals.len() {
        1 => [0, 0, 0, 0],
        2 => [0, 1, 0, 1],
        3 => [0, 1, 2, 1],
        _ => [0, 1, 2, 3],
    };
    for (n, &p) in longs.iter().enumerate() {
        out.push((p, vals[pick[n]]));
    }
    true
}

/// `<line-width> || <line-style> || <color>`.
fn border_parts(
    data: &mut SheetData,
    items: &[Item],
    s: usize,
    e: usize,
) -> Option<[Option<Value>; 3]> {
    let c = comps(items, s, e);
    if c.is_empty() || c.len() > 3 {
        return None;
    }
    let mut parts: [Option<Value>; 3] = [None, None, None];
    for k in c {
        let it = &items[k];
        if parts[1].is_none() {
            if let Some(v) = kw_in(it, BORDER_STYLE) {
                parts[1] = Some(v);
                continue;
            }
        }
        if parts[0].is_none() {
            if let Some(v) =
                kw_in(it, BORDER_WIDTH_KW).or_else(|| length(data, items, k, false, true))
            {
                parts[0] = Some(v);
                continue;
            }
        }
        if parts[2].is_none() {
            if let Some(v) = color_value(items, k) {
                parts[2] = Some(v);
                continue;
            }
        }
        return None;
    }
    Some(parts)
}

/// Parse a shorthand (no `var()`, not CSS-wide). Omitted components are set to `initial`.
pub(crate) fn parse_shorthand(
    data: &mut SheetData,
    sh: Sh,
    items: &[Item],
    s: usize,
    e: usize,
    out: &mut Vec<(PropId, Value)>,
) -> bool {
    use PropId as P;
    let longs = shorthand_longhands(sh);
    let init = Value::Wide(Wide::Initial);
    match sh {
        Sh::Margin
        | Sh::Padding
        | Sh::Inset
        | Sh::BorderWidth
        | Sh::BorderStyle
        | Sh::BorderColor => box_values(data, items, s, e, longs, out),
        Sh::BorderTop
        | Sh::BorderRight
        | Sh::BorderBottom
        | Sh::BorderLeft
        | Sh::Border
        | Sh::BorderInline
        | Sh::BorderBlock => {
            let Some(parts) = border_parts(data, items, s, e) else {
                return false;
            };
            let n = longs.len() / 3;
            for (i, &p) in longs.iter().enumerate() {
                out.push((p, parts[i / n.max(1)].unwrap_or(init)));
            }
            true
        }
        Sh::Font => {
            let c = comps(items, s, e);
            let mut style = None;
            let mut weight = None;
            let mut i = 0;
            // [ style || variant || weight ]? (each `normal` fills one slot)
            let mut prefix = 0;
            while i < c.len() && prefix < 3 {
                let it = &items[c[i]];
                match ident_kw(it) {
                    Some(Kw::Normal) => {}
                    Some(Kw::Italic | Kw::Oblique) if style.is_none() => {
                        style = Some(Value::Kw(ident_kw(it).unwrap_or(Kw::Normal)))
                    }
                    Some(Kw::SmallCaps) => {}
                    Some(k @ (Kw::Bold | Kw::Bolder | Kw::Lighter)) if weight.is_none() => {
                        weight = Some(Value::Kw(k))
                    }
                    _ => match it {
                        Item::Token(Token::Number(n))
                            if weight.is_none() && (1.0..=1000.0).contains(&n.value) =>
                        {
                            weight = Some(Value::Num(n.value as f32))
                        }
                        _ => break,
                    },
                }
                prefix += 1;
                i += 1;
            }
            let Some(&size_k) = c.get(i) else {
                return false;
            };
            let Some(size) = longhand_component(data, P::FontSize, items, size_k, &items[size_k])
            else {
                return false;
            };
            i += 1;
            let mut line_height = None;
            if matches!(
                c.get(i).map(|&k| &items[k]),
                Some(Item::Token(Token::Delim('/')))
            ) {
                let Some(&lk) = c.get(i + 1) else {
                    return false;
                };
                let Some(lh) = longhand_component(data, P::LineHeight, items, lk, &items[lk])
                else {
                    return false;
                };
                line_height = Some(lh);
                i += 2;
            }
            let Some(&fam_start) = c.get(i) else {
                return false;
            };
            let Some(fams) = families(data, items, fam_start, e) else {
                return false;
            };
            out.push((P::FontStyle, style.unwrap_or(init)));
            out.push((P::FontWeight, weight.unwrap_or(init)));
            out.push((P::FontSize, size));
            out.push((P::LineHeight, line_height.unwrap_or(init)));
            out.push((P::FontFamily, fams));
            true
        }
        Sh::Background => {
            // Only the color of the final layer matters in phase 2.
            let c = comps(items, s, e);
            let last_layer = c
                .iter()
                .rposition(|&k| matches!(items[k], Item::Token(Token::Comma)))
                .map_or(0, |p| p + 1);
            let mut color = None;
            for &k in &c[last_layer..] {
                if let Some(v) = color_value(items, k) {
                    if color.is_some() {
                        return false;
                    }
                    color = Some(v);
                }
            }
            out.push((
                P::BackgroundColor,
                color.unwrap_or(Value::Color(Rgba::TRANSPARENT)),
            ));
            // The layers' images (other layer components are skipped when computed).
            if crate::decor::parse_images(items, s, e, true, &grid_len_check, &color_check)
                .is_none()
            {
                return false;
            }
            out.push((
                P::BackgroundImage,
                Value::Tokens(data.push_items(items, s, e)),
            ));
            // The layers carry their own position, size, repeat, origin and clip (parsed with
            // the images); the longhands are reset so an earlier longhand does not override
            // them.
            for p in [
                P::BackgroundPosition,
                P::BackgroundSize,
                P::BackgroundRepeat,
                P::BackgroundOrigin,
                P::BackgroundClip,
            ] {
                out.push((p, init));
            }
            true
        }
        Sh::BorderRadius => {
            let Some(corners) = crate::decor::radius_shorthand(items, s, e) else {
                return false;
            };
            for (&p, (h, v)) in longs.iter().zip(corners) {
                let a = (h, syntax::next_sibling(items, h));
                let b = (v, syntax::next_sibling(items, v));
                if crate::decor::parse_radius(items, a.0, a.1, &grid_len_check).is_none()
                    || crate::decor::parse_radius(items, b.0, b.1, &grid_len_check).is_none()
                {
                    return false;
                }
                out.push((p, Value::Tokens(data.push_pair(items, a, b))));
            }
            true
        }
        Sh::TextDecoration => {
            let c = comps(items, s, e);
            let mut flags = 0u8;
            let mut none = false;
            let mut color = None;
            for k in c {
                let it = &items[k];
                match ident_kw(it) {
                    Some(Kw::None) if flags == 0 && !none => none = true,
                    Some(kw) if deco_flag(kw).is_some() && !none => {
                        flags |= deco_flag(kw).unwrap_or(0)
                    }
                    Some(Kw::Solid | Kw::Double | Kw::Dotted | Kw::Dashed | Kw::Wavy) => {}
                    _ => match color_value(items, k) {
                        Some(v) if color.is_none() => color = Some(v),
                        Some(_) => return false,
                        None => {
                            if length(data, items, k, true, false).is_none() {
                                return false;
                            }
                        }
                    },
                }
            }
            out.push((P::TextDecorationLine, Value::Deco(flags)));
            out.push((P::TextDecorationColor, color.unwrap_or(init)));
            true
        }
        Sh::Overflow
        | Sh::Gap
        | Sh::MarginInline
        | Sh::MarginBlock
        | Sh::PaddingInline
        | Sh::PaddingBlock
        | Sh::InsetInline
        | Sh::InsetBlock => {
            let c = comps(items, s, e);
            let (a, b) = match c.as_slice() {
                [a] => (*a, *a),
                [a, b] => (*a, *b),
                _ => return false,
            };
            let (Some(&la), Some(&lb)) = (longs.first(), longs.get(1)) else {
                return false;
            };
            let (Some(va), Some(vb)) = (
                longhand_component(data, la, items, a, &items[a]),
                longhand_component(data, lb, items, b, &items[b]),
            ) else {
                return false;
            };
            out.push((la, va));
            out.push((lb, vb));
            true
        }
        Sh::FlexFlow => {
            let c = comps(items, s, e);
            if c.is_empty() || c.len() > 2 {
                return false;
            }
            let (mut dir, mut wrap) = (None, None);
            for k in c {
                let it = &items[k];
                if dir.is_none() {
                    if let Some(v) = kw_in(it, FLEX_DIRECTION) {
                        dir = Some(v);
                        continue;
                    }
                }
                if wrap.is_none() {
                    if let Some(v) = kw_in(it, FLEX_WRAP) {
                        wrap = Some(v);
                        continue;
                    }
                }
                return false;
            }
            out.push((P::FlexDirection, dir.unwrap_or(init)));
            out.push((P::FlexWrap, wrap.unwrap_or(init)));
            true
        }
        Sh::Flex => flex_shorthand(data, items, s, e, out),
        Sh::Columns => columns_shorthand(data, items, s, e, out),
        Sh::Animation | Sh::Transition => {
            let Some(lists) = crate::anim::split_shorthand(sh, items, s, e) else {
                return false;
            };
            for (&p, list) in longs.iter().zip(lists) {
                if !crate::anim::valid_longhand(p, &list, 0, list.len()) {
                    return false;
                }
                out.push((p, Value::Tokens(data.push_items(&list, 0, list.len()))));
            }
            true
        }
        Sh::GridRow | Sh::GridColumn | Sh::GridArea => {
            let max = if sh == Sh::GridArea { 4 } else { 2 };
            let Some(parts) = crate::grid::slash_parts(items, s, e, max) else {
                return false;
            };
            let mut vals: Vec<(Value, bool)> = Vec::new();
            for &(a, b) in &parts {
                let Some(line) = crate::grid::parse_line(items, a, b) else {
                    return false;
                };
                let named = matches!(line, crate::grid::GridLine::Area(_));
                vals.push((Value::Tokens(data.push_items(items, a, b)), named));
            }
            // Omitted lines copy an area name from their counterpart, else `auto`
            // (CSS Grid 1 §8.4): for `grid-area` the column start copies the row start, the
            // row end the row start, the column end the column start.
            let copy = |v: &(Value, bool)| {
                if v.1 {
                    *v
                } else {
                    (Value::Kw(Kw::Auto), false)
                }
            };
            while vals.len() < longs.len() {
                let n = vals.len();
                let from = if sh == Sh::GridArea { n % 2 } else { 0 };
                let src = vals[from.min(n - 1)];
                let src = if sh == Sh::GridArea && n == 1 {
                    vals[0]
                } else {
                    src
                };
                vals.push(copy(&src));
            }
            for (&p, (v, _)) in longs.iter().zip(vals) {
                out.push((p, v));
            }
            true
        }
        Sh::GridTemplate => {
            let Some([rows, cols, areas]) = grid_template(data, items, s, e) else {
                return false;
            };
            out.push((P::GridTemplateRows, rows));
            out.push((P::GridTemplateColumns, cols));
            out.push((P::GridTemplateAreas, areas));
            true
        }
        Sh::Grid => grid_shorthand(data, items, s, e, out),
        Sh::PlaceItems | Sh::PlaceSelf | Sh::PlaceContent => {
            let c = comps(items, s, e);
            let (a, b) = match c.as_slice() {
                [a] => (*a, *a),
                [a, b] => (*a, *b),
                _ => return false,
            };
            let (Some(&la), Some(&lb)) = (longs.first(), longs.get(1)) else {
                return false;
            };
            let (Some(va), Some(vb)) = (
                longhand_component(data, la, items, a, &items[a]),
                longhand_component(data, lb, items, b, &items[b]),
            ) else {
                return false;
            };
            out.push((la, va));
            out.push((lb, vb));
            true
        }
        // `text-wrap: <'text-wrap-mode'> || <'text-wrap-style'>` (CSS Text 4 §6.1). The mode
        // (`wrap`/`nowrap`) is accepted and not applied: `white-space` decides wrapping here.
        Sh::TextWrap => {
            let c = comps(items, s, e);
            let mut mode = false;
            let mut style = None;
            for k in c {
                match ident_kw(&items[k]) {
                    Some(Kw::Wrap | Kw::Nowrap) if !mode => mode = true,
                    Some(kw) if TEXT_WRAP_STYLE.contains(&kw) && style.is_none() => {
                        style = Some(Value::Kw(kw))
                    }
                    _ => return false,
                }
            }
            if !mode && style.is_none() {
                return false;
            }
            out.push((P::TextWrapStyle, style.unwrap_or(init)));
            true
        }
        Sh::ListStyle => {
            let c = comps(items, s, e);
            let mut ty = None;
            for k in c {
                let it = &items[k];
                match ident_kw(it) {
                    Some(Kw::Inside | Kw::Outside) => {}
                    Some(kw) if LIST_STYLE_TYPE.contains(&kw) && ty.is_none() => {
                        ty = Some(Value::Kw(kw))
                    }
                    Some(Kw::None) => {}
                    _ => match it {
                        Item::Token(Token::Url(_)) => {}
                        Item::Block {
                            kind: BlockKind::Function(_),
                            ..
                        } => {}
                        _ => return false,
                    },
                }
            }
            out.push((P::ListStyleType, ty.unwrap_or(init)));
            true
        }
    }
}

/// `flex: none | [ <'flex-grow'> <'flex-shrink'>? || <'flex-basis'> ]` (CSS Flexbox 1 §7.2):
/// omitted factors are 1, an omitted basis is 0; `auto` is `1 1 auto`.
fn flex_shorthand(
    data: &mut SheetData,
    items: &[Item],
    s: usize,
    e: usize,
    out: &mut Vec<(PropId, Value)>,
) -> bool {
    use PropId as P;
    let c = comps(items, s, e);
    if let [k] = c.as_slice() {
        if ident_kw(&items[*k]) == Some(Kw::None) {
            out.push((P::FlexGrow, Value::Num(0.0)));
            out.push((P::FlexShrink, Value::Num(0.0)));
            out.push((P::FlexBasis, Value::Kw(Kw::Auto)));
            return true;
        }
    }
    if c.is_empty() || c.len() > 3 {
        return false;
    }
    let (mut grow, mut shrink, mut basis) = (None::<f32>, None::<f32>, None::<Value>);
    // Index of the component that set `grow` (shrink must follow it directly).
    let mut grow_at = usize::MAX;
    for (i, &k) in c.iter().enumerate() {
        let it = &items[k];
        if let Item::Token(Token::Number(n)) = it {
            if n.value < 0.0 {
                return false;
            }
            if grow.is_none() {
                grow = Some(clampf(n.value));
                grow_at = i;
                continue;
            }
            if shrink.is_none() && grow_at + 1 == i {
                shrink = Some(clampf(n.value));
                continue;
            }
            // A unitless zero after two flex factors is the basis.
            if basis.is_none() && n.value == 0.0 {
                basis = Some(Value::Len(0.0, crate::values::Unit::Px));
                continue;
            }
            return false;
        }
        if basis.is_some() {
            return false;
        }
        match longhand_component(data, P::FlexBasis, items, k, it) {
            Some(v) => basis = Some(v),
            None => return false,
        }
    }
    out.push((P::FlexGrow, Value::Num(grow.unwrap_or(1.0))));
    out.push((P::FlexShrink, Value::Num(shrink.unwrap_or(1.0))));
    out.push((
        P::FlexBasis,
        basis.unwrap_or(Value::Len(0.0, crate::values::Unit::Px)),
    ));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(name: &str, value: &str) -> Option<Vec<(PropId, Value)>> {
        let mut data = SheetData::default();
        let (items, _) = syntax::tokenize_items(value, 10_000, 10);
        if !parse_declaration(&mut data, name, &items, 0, items.len(), false) {
            return None;
        }
        Some(
            data.decls
                .iter()
                .filter_map(|d| match d.target {
                    Target::Prop(p) => Some((p, d.value)),
                    Target::Custom(_) => None,
                })
                .collect(),
        )
    }

    #[test]
    fn longhands_and_shorthands() {
        assert_eq!(
            parse("margin", "1px 2em"),
            Some(vec![
                (PropId::MarginTop, Value::Len(1.0, Unit::Px)),
                (PropId::MarginRight, Value::Len(2.0, Unit::Em)),
                (PropId::MarginBottom, Value::Len(1.0, Unit::Px)),
                (PropId::MarginLeft, Value::Len(2.0, Unit::Em)),
            ])
        );
        assert_eq!(parse("padding", "-1px"), None);
        assert_eq!(
            parse("DISPLAY", "Block"),
            Some(vec![(PropId::Display, Value::Kw(Kw::Block))])
        );
        assert_eq!(parse("display", "block inline"), None);
        assert_eq!(parse("unknown-prop", "1px"), None);
        assert!(parse("font", "italic bold 12px/1.5 Georgia, serif").is_some());
        assert!(parse("font", "12px").is_none());
        assert!(parse("border", "1px solid red").is_some());
        assert!(parse("width", "var(--w, 10px)").is_some());
    }
}
