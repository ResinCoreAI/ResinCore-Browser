//! The real implementations of layout's three adapter traits (phase-2 design §4–§7):
//!
//! - [`CssStyles`]: [`StyleSource`] over `resincore_css::Styles`.
//! - [`TextShaper`]: [`Shaper`] over `resincore_text::FontSet` + `resincore_text::shape`.
//! - [`TextBreaker`]: [`LineBreaker`] over `resincore_text::line_breaks`.
//!
//! Layout keeps its own copies of the shared value types (`GlyphRun`, `FontId`, `Rgba`, ...);
//! these adapters convert at the boundary. Everything stays integer 1/64 px; the only float is
//! `size_px = size / 64`, which is exact for every size layout produces.
//!
//! # Conventions fixed here
//!
//! - **Glyph offsets are y up** in layout's [`GlyphRun`] (the GPOS convention that
//!   `resincore-paint` reads: a glyph is drawn at `(pen_x + dx, baseline_y - dy)`).
//!   `resincore_text` reports y down, so [`TextShaper::shape`] negates `y`. Layout never reads
//!   offsets itself.
//! - **Clusters inside Thai runs are Thai Character Clusters** (`resincore_text::thai_clusters`),
//!   not grapheme clusters: layout's emergency breaks (`overflow-wrap`) and min-content
//!   widths cut between clusters, and a grapheme boundary may separate a leading vowel
//!   (เ แ โ ใ ไ) from its consonant.
//! - **Long runs are shaped in pieces** cut at line-break opportunities (else Thai cluster or
//!   grapheme boundaries) so that no piece exhausts `FontLimits::max_lookup_applications`;
//!   a piece that still reports `ShapeStats::truncated` is halved and shaped again.
//!   [`TextShaper::truncated_runs`] counts pieces that stayed truncated (tests assert 0).
//! - **Control characters** (tab, line feed, ...) are shaped as spaces so they never draw a
//!   `.notdef` box; layout sets the advance of preserved tabs itself.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use resincore_css::{self as css, ComputedStyle, FontFamily, Styles};
use resincore_dom::NodeId;
use resincore_text::{self as text, FontSet, Script, ShapeRequest};

use crate::geom::{MAX_COORD, PX};
use crate::style::{
    BorderStyle, BoxSizing, Clear, DecorationLines, Display, Float, FontQuery, LayoutStyle, Length,
    LineBreakStrictness, LineHeight, ListStyleType, Overflow, OverflowWrap, Position, Rgba,
    StyleId, StyleSource, TextAlign, TextTransform, TextWrapStyle, Translation, Visibility,
    WhiteSpace, WordBreak,
};
use crate::text::{
    BreakKind, FontId, FontMetrics, GlyphRun, LineBreakOptions, LineBreaker, Shaper,
};

// ---------------------------------------------------------------------------------------------
// Styles
// ---------------------------------------------------------------------------------------------

/// [`StyleSource`] over the computed styles of `resincore-css`.
///
/// Every style group is converted once, up front, so lookups are a vector index. The layout
/// [`StyleId`] of a node is the css group index ([`css::StyleId::index`]). `font-family`
/// lists are interned: [`FontQuery::family`] is an index into [`CssStyles::families`].
#[derive(Clone, Debug)]
pub struct CssStyles<'a> {
    styles: &'a Styles,
    converted: Vec<LayoutStyle>,
    families: Vec<Arc<[FontFamily]>>,
    /// Grid properties per group, `None` when all initial (shared between equal groups).
    grids: Vec<Option<Arc<crate::GridSpec>>>,
    /// Paint decorations per group (shared between equal groups).
    decors: Vec<Option<Arc<css::decor::BoxDecor>>>,
}

/// Most distinct `font-family` lists interned; later lists share key 0.
const MAX_FAMILY_LISTS: usize = 65_536;

impl<'a> CssStyles<'a> {
    /// Convert every style group of `styles`.
    pub fn new(styles: &'a Styles) -> CssStyles<'a> {
        let mut families: Vec<Arc<[FontFamily]>> = Vec::new();
        let mut index: HashMap<Arc<[FontFamily]>, u32> = HashMap::new();
        let mut converted = Vec::with_capacity(styles.group_count());
        let mut grids = Vec::with_capacity(styles.group_count());
        let mut grid_index: HashMap<crate::GridSpec, Arc<crate::GridSpec>> = HashMap::new();
        let mut decors = Vec::with_capacity(styles.group_count());
        let mut decor_index: HashMap<css::decor::BoxDecor, Arc<css::decor::BoxDecor>> =
            HashMap::new();
        for i in 0..styles.group_count() {
            let Some(cs) = styles.group(i) else {
                converted.push(LayoutStyle::default());
                grids.push(None);
                decors.push(None);
                continue;
            };
            decors.push(css::decor::BoxDecor::of(cs).map(|d| {
                decor_index
                    .entry(d.clone())
                    .or_insert_with(|| Arc::new(d))
                    .clone()
            }));
            let g = grid_spec(cs);
            grids.push((g != crate::GridSpec::default()).then(|| {
                grid_index
                    .entry(g.clone())
                    .or_insert_with(|| Arc::new(g))
                    .clone()
            }));
            let family = match index.get(&cs.font_family) {
                Some(&k) => k,
                None if families.len() < MAX_FAMILY_LISTS => {
                    let k = families.len() as u32;
                    families.push(cs.font_family.clone());
                    index.insert(cs.font_family.clone(), k);
                    k
                }
                None => 0,
            };
            converted.push(convert_style(cs, family));
        }
        CssStyles {
            styles,
            converted,
            families,
            grids,
            decors,
        }
    }

    /// The interned `font-family` lists; [`FontQuery::family`] indexes this.
    pub fn families(&self) -> &[Arc<[FontFamily]>] {
        &self.families
    }
}

impl StyleSource for CssStyles<'_> {
    fn style_id(&self, node: NodeId) -> Option<StyleId> {
        let id = self.styles.style_id(node)?;
        u32::try_from(id.index())
            .ok()
            .filter(|&i| i != StyleId::ANONYMOUS.0)
            .map(StyleId)
    }

    fn layout_style(&self, id: StyleId) -> Option<LayoutStyle> {
        self.converted.get(id.0 as usize).copied()
    }

    fn grid_spec(&self, id: StyleId) -> Option<Arc<crate::GridSpec>> {
        self.grids.get(id.0 as usize).cloned().flatten()
    }

    fn box_decor(&self, id: StyleId) -> Option<Arc<css::decor::BoxDecor>> {
        self.decors.get(id.0 as usize).cloned().flatten()
    }

    fn maps_size_attributes(&self) -> bool {
        self.styles.presentational_hints()
    }

    fn pseudo(&self, node: NodeId, after: bool) -> Option<(StyleId, Arc<str>)> {
        let (id, text) = self.styles.pseudo(node, after)?;
        let id = u32::try_from(id.index())
            .ok()
            .filter(|&i| i != StyleId::ANONYMOUS.0)?;
        Some((StyleId(id), Arc::from(text)))
    }
}

/// The grid properties of one computed style as layout's [`crate::GridSpec`].
fn grid_spec(cs: &ComputedStyle) -> crate::GridSpec {
    use crate::{GridAreas, GridLine, RepeatCount, TrackBreadth, TrackEntry, TrackSize};
    use css::grid as g;
    let breadth = |b: g::TrackBreadth| match b {
        g::TrackBreadth::Length(l) => TrackBreadth::Length(length(l)),
        g::TrackBreadth::Fr(f) => TrackBreadth::Fr(f),
        g::TrackBreadth::Auto => TrackBreadth::Auto,
        g::TrackBreadth::MinContent => TrackBreadth::MinContent,
        g::TrackBreadth::MaxContent => TrackBreadth::MaxContent,
        g::TrackBreadth::FitContent(l) => TrackBreadth::FitContent(length(l)),
    };
    let size = |t: &g::TrackSize| TrackSize {
        min: breadth(t.min),
        max: breadth(t.max),
    };
    let count = |n: g::RepeatCount| match n {
        g::RepeatCount::Count(n) => RepeatCount::Count(n),
        g::RepeatCount::AutoFill => RepeatCount::AutoFill,
        g::RepeatCount::AutoFit => RepeatCount::AutoFit,
    };
    let list = |l: &[g::TrackEntry]| -> Vec<TrackEntry> {
        l.iter()
            .map(|e| match e {
                g::TrackEntry::Single(t) => TrackEntry::Single(size(t)),
                g::TrackEntry::Repeat(n, ts) => {
                    TrackEntry::Repeat(count(*n), ts.iter().map(size).collect())
                }
                g::TrackEntry::Names(n) => TrackEntry::Names(n.to_vec()),
                g::TrackEntry::NamedRepeat(n, ts, names) => TrackEntry::NamedRepeat(
                    count(*n),
                    ts.iter().map(size).collect(),
                    names.iter().map(|v| v.to_vec()).collect(),
                ),
            })
            .collect()
    };
    let line = |l: &g::GridLine| match l {
        g::GridLine::Auto => GridLine::Auto,
        g::GridLine::Line(n) => GridLine::Line(*n),
        g::GridLine::Span(n) => GridLine::Span(*n),
        g::GridLine::Area(a) => GridLine::Area(a.clone()),
        g::GridLine::Named(a, n) => GridLine::Named(a.clone(), *n),
        g::GridLine::SpanNamed(a, n) => GridLine::SpanNamed(a.clone(), *n),
    };
    crate::GridSpec {
        columns: list(&cs.grid_template_columns),
        rows: list(&cs.grid_template_rows),
        areas: cs.grid_template_areas.as_ref().map(|a| GridAreas {
            rows: a.rows,
            columns: a.columns,
            areas: a.areas.to_vec(),
        }),
        auto_columns: cs.grid_auto_columns.iter().map(size).collect(),
        auto_rows: cs.grid_auto_rows.iter().map(size).collect(),
        flow_column: cs.grid_auto_flow.column,
        dense: cs.grid_auto_flow.dense,
        row: [line(&cs.grid_row.0), line(&cs.grid_row.1)],
        column: [line(&cs.grid_column.0), line(&cs.grid_column.1)],
    }
}

fn length(l: css::Length) -> Length {
    match l {
        css::Length::Auto => Length::Auto,
        css::Length::Px(v) => Length::Px(v),
        css::Length::Percent(p) => Length::Percent(p),
        css::Length::Calc(v, p) => Length::Calc(v, p),
    }
}

fn sides<T: Copy, U>(s: css::Sides<T>, f: impl Fn(T) -> U) -> [U; 4] {
    [f(s.top), f(s.right), f(s.bottom), f(s.left)]
}

fn rgba(c: css::Rgba) -> Rgba {
    Rgba::new(c.r, c.g, c.b, c.a)
}

/// One computed style as layout's [`LayoutStyle`]; `family` is the interned family key.
pub fn convert_style(cs: &ComputedStyle, family: u32) -> LayoutStyle {
    let display = match cs.display {
        css::Display::Block => Display::Block,
        css::Display::Inline => Display::Inline,
        css::Display::InlineBlock => Display::InlineBlock,
        css::Display::ListItem => Display::ListItem,
        css::Display::None => Display::None,
    };
    let position = match cs.position {
        css::Position::Static => Position::Static,
        // Phase 2 has no scrolling containers to stick to: `sticky` stays in flow.
        css::Position::Relative | css::Position::Sticky => Position::Relative,
        css::Position::Absolute => Position::Absolute,
        css::Position::Fixed => Position::Fixed,
    };
    let float = match cs.float {
        css::Float::None => Float::None,
        css::Float::Left => Float::Left,
        css::Float::Right => Float::Right,
    };
    let clear = match cs.clear {
        css::Clear::None => Clear::None,
        css::Clear::Left => Clear::Left,
        css::Clear::Right => Clear::Right,
        css::Clear::Both => Clear::Both,
    };
    let border_style = sides(cs.border_style, |b| match b {
        css::BorderStyle::None => BorderStyle::None,
        css::BorderStyle::Hidden => BorderStyle::Hidden,
        css::BorderStyle::Solid => BorderStyle::Solid,
        _ => BorderStyle::Other,
    });
    let line_height = match cs.line_height {
        css::LineHeight::Normal => LineHeight::Normal,
        // The css number is 1/1024 of this group's font size; resolving it here is exact and
        // anonymous children (the only boxes that inherit layout's value) share the size.
        css::LineHeight::Number(_) => LineHeight::Px(cs.line_height_px(0).clamp(0, MAX_COORD)),
        css::LineHeight::Px(v) => LineHeight::Px(v.clamp(0, MAX_COORD)),
    };
    let text_align = match cs.text_align {
        css::TextAlign::Start | css::TextAlign::Left => TextAlign::Left,
        css::TextAlign::End | css::TextAlign::Right => TextAlign::Right,
        css::TextAlign::Center => TextAlign::Center,
        css::TextAlign::Justify => TextAlign::Justify,
    };
    let white_space = match cs.white_space {
        css::WhiteSpace::Normal => WhiteSpace::Normal,
        css::WhiteSpace::Pre => WhiteSpace::Pre,
        css::WhiteSpace::Nowrap => WhiteSpace::Nowrap,
        css::WhiteSpace::PreWrap | css::WhiteSpace::BreakSpaces => WhiteSpace::PreWrap,
        css::WhiteSpace::PreLine => WhiteSpace::PreLine,
    };
    let (word_break, legacy_break_word) = match cs.word_break {
        css::WordBreak::Normal => (WordBreak::Normal, false),
        css::WordBreak::BreakAll => (WordBreak::BreakAll, false),
        css::WordBreak::KeepAll => (WordBreak::KeepAll, false),
        css::WordBreak::BreakWord => (WordBreak::Normal, true),
    };
    let overflow_wrap = match cs.overflow_wrap {
        _ if legacy_break_word => OverflowWrap::Anywhere,
        css::OverflowWrap::Normal => OverflowWrap::Normal,
        css::OverflowWrap::BreakWord => OverflowWrap::BreakWord,
        css::OverflowWrap::Anywhere => OverflowWrap::Anywhere,
    };
    let line_break = match cs.line_break {
        css::LineBreak::Auto => LineBreakStrictness::Auto,
        css::LineBreak::Loose => LineBreakStrictness::Loose,
        css::LineBreak::Normal => LineBreakStrictness::Normal,
        css::LineBreak::Strict => LineBreakStrictness::Strict,
        css::LineBreak::Anywhere => LineBreakStrictness::Anywhere,
    };
    let list_style_type = match cs.list_style_type {
        css::ListStyleType::None => ListStyleType::None,
        css::ListStyleType::Disc | css::ListStyleType::Circle | css::ListStyleType::Square => {
            ListStyleType::Disc
        }
        css::ListStyleType::Thai => ListStyleType::Thai,
        _ => ListStyleType::Decimal,
    };
    let visibility = match cs.visibility {
        css::Visibility::Visible => Visibility::Visible,
        css::Visibility::Hidden => Visibility::Hidden,
        css::Visibility::Collapse => Visibility::Collapse,
    };
    let overflow = match cs.overflow {
        css::Overflow::Visible => Overflow::Visible,
        _ => Overflow::Hidden,
    };
    LayoutStyle {
        display,
        position,
        inset: sides(cs.inset, length),
        float,
        clear,
        width: length(cs.width),
        height: length(cs.height),
        min_width: length(cs.min_width),
        min_height: length(cs.min_height),
        max_width: length(cs.max_width),
        max_height: length(cs.max_height),
        margin: sides(cs.margin, length),
        padding: sides(cs.padding, length),
        border_width: sides(cs.border_width, |w| w),
        border_style,
        border_color: sides(cs.border_color, rgba),
        box_sizing: match cs.box_sizing {
            css::BoxSizing::ContentBox => BoxSizing::ContentBox,
            css::BoxSizing::BorderBox => BoxSizing::BorderBox,
        },
        color: rgba(cs.color),
        background_color: rgba(cs.background_color),
        font: FontQuery {
            family,
            size: cs.font_size.clamp(0, MAX_COORD),
            weight: cs.font_weight,
            italic: cs.font_style != css::FontStyle::Normal,
        },
        line_height,
        text_align,
        text_indent: length(cs.text_indent),
        text_decoration: DecorationLines {
            underline: cs
                .text_decoration_line
                .contains(css::TextDecorationLine::UNDERLINE),
            line_through: cs
                .text_decoration_line
                .contains(css::TextDecorationLine::LINE_THROUGH),
        },
        white_space,
        text_wrap_style: match cs.text_wrap_style {
            css::TextWrapStyle::Balance => TextWrapStyle::Balance,
            css::TextWrapStyle::Pretty => TextWrapStyle::Pretty,
            css::TextWrapStyle::Auto | css::TextWrapStyle::Stable => TextWrapStyle::Auto,
        },
        text_transform: match cs.text_transform {
            css::TextTransform::None => TextTransform::None,
            css::TextTransform::Uppercase => TextTransform::Uppercase,
            css::TextTransform::Lowercase => TextTransform::Lowercase,
            css::TextTransform::Capitalize => TextTransform::Capitalize,
        },
        letter_spacing: cs.letter_spacing,
        word_break,
        overflow_wrap,
        line_break,
        list_style_type,
        visibility,
        overflow,
        ..phase3_fields(cs)
    }
}

/// The phase-3 fields of [`LayoutStyle`] (WP-L0); the phase-2 fields come from
/// [`convert_style`] and are unchanged. Values are clamped to layout's coordinate range.
fn phase3_fields(cs: &ComputedStyle) -> LayoutStyle {
    use crate::style::{
        AlignContent as LAc, AlignItems as LAi, AspectRatio, BorderCollapse, CaptionSide,
        DisplayInside as LDi, EmptyCells, FlexBasis as LFb, FlexDirection, FlexWrap,
        JustifyContent as LJc, OverflowAxis, SizeKeyword, SizeKeywords, TableLayout,
        VerticalAlign as LVa,
    };
    let clamp_len = |l: css::Length| match length(l) {
        Length::Px(v) => Length::Px(v.clamp(-MAX_COORD, MAX_COORD)),
        l => l,
    };
    let display_inside = match cs.display_inside {
        css::DisplayInside::Flow => LDi::Flow,
        css::DisplayInside::FlowRoot => LDi::FlowRoot,
        css::DisplayInside::Flex => LDi::Flex,
        css::DisplayInside::Grid => LDi::Grid,
        css::DisplayInside::Table => LDi::Table,
        css::DisplayInside::TableRowGroup => LDi::TableRowGroup,
        css::DisplayInside::TableHeaderGroup => LDi::TableHeaderGroup,
        css::DisplayInside::TableFooterGroup => LDi::TableFooterGroup,
        css::DisplayInside::TableRow => LDi::TableRow,
        css::DisplayInside::TableCell => LDi::TableCell,
        css::DisplayInside::TableColumnGroup => LDi::TableColumnGroup,
        css::DisplayInside::TableColumn => LDi::TableColumn,
        css::DisplayInside::TableCaption => LDi::TableCaption,
        css::DisplayInside::Contents => LDi::Contents,
    };
    let axis = |o: css::Overflow| match o {
        css::Overflow::Visible => OverflowAxis::Visible,
        css::Overflow::Hidden => OverflowAxis::Hidden,
        css::Overflow::Clip => OverflowAxis::Clip,
        css::Overflow::Scroll => OverflowAxis::Scroll,
        css::Overflow::Auto => OverflowAxis::Auto,
    };
    let vertical_align = match cs.vertical_align {
        css::VerticalAlign::Baseline => LVa::Baseline,
        css::VerticalAlign::Sub => LVa::Sub,
        css::VerticalAlign::Super => LVa::Super,
        css::VerticalAlign::TextTop => LVa::TextTop,
        css::VerticalAlign::TextBottom => LVa::TextBottom,
        css::VerticalAlign::Middle => LVa::Middle,
        css::VerticalAlign::Top => LVa::Top,
        css::VerticalAlign::Bottom => LVa::Bottom,
        css::VerticalAlign::Length(l) => match clamp_len(l) {
            Length::Auto => LVa::Baseline,
            l => LVa::Length(l),
        },
    };
    let align_items = |a: css::AlignItems| match a {
        css::AlignItems::Normal => LAi::Normal,
        css::AlignItems::Stretch => LAi::Stretch,
        css::AlignItems::FlexStart => LAi::FlexStart,
        css::AlignItems::FlexEnd => LAi::FlexEnd,
        css::AlignItems::Center => LAi::Center,
        css::AlignItems::Baseline => LAi::Baseline,
        css::AlignItems::LastBaseline => LAi::LastBaseline,
        css::AlignItems::Start => LAi::Start,
        css::AlignItems::End => LAi::End,
        css::AlignItems::SelfStart => LAi::SelfStart,
        css::AlignItems::SelfEnd => LAi::SelfEnd,
    };
    let factor = |f: i32| f.clamp(0, css::MAX_FLEX_FACTOR);
    // translate · rotate · scale · transform (CSS Transforms 2 §6).
    let [t, translate, rotate, scale] = &cs.transforms;
    let used = translate.then(rotate).then(scale).then(t);
    // A 3D function or a `perspective` makes a stacking context too, even when the 2D part
    // is the identity (`rotateY(-6deg)`).
    let transformed = !used.is_identity()
        || cs.transforms_3d.iter().any(Option::is_some)
        || cs.perspective.is_some();
    let shift = |s: css::transform::Shift| {
        [s.px, s.w, s.h].map(|v| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32)
    };
    let translation = Translation {
        x: shift(used.tx),
        y: shift(used.ty),
    };
    let opacity = if transformed && used.is_degenerate() {
        0
    } else {
        cs.opacity
    };
    LayoutStyle {
        display_inside,
        sticky: cs.position == css::Position::Sticky,
        overflow_x: axis(cs.overflow_x),
        overflow_y: axis(cs.overflow_y),
        z_index: cs.z_index,
        opacity,
        transformed,
        translation,
        vertical_align,
        text_decoration_color: rgba(cs.text_decoration_color),
        flex_direction: match cs.flex_direction {
            css::FlexDirection::Row => FlexDirection::Row,
            css::FlexDirection::RowReverse => FlexDirection::RowReverse,
            css::FlexDirection::Column => FlexDirection::Column,
            css::FlexDirection::ColumnReverse => FlexDirection::ColumnReverse,
        },
        flex_wrap: match cs.flex_wrap {
            css::FlexWrap::Nowrap => FlexWrap::Nowrap,
            css::FlexWrap::Wrap => FlexWrap::Wrap,
            css::FlexWrap::WrapReverse => FlexWrap::WrapReverse,
        },
        flex_grow: factor(cs.flex_grow),
        flex_shrink: factor(cs.flex_shrink),
        flex_basis: match cs.flex_basis {
            css::FlexBasis::Auto => LFb::Auto,
            css::FlexBasis::Content => LFb::Content,
            css::FlexBasis::MinContent => LFb::MinContent,
            css::FlexBasis::MaxContent => LFb::MaxContent,
            css::FlexBasis::FitContent => LFb::FitContent,
            css::FlexBasis::Length(l) => match clamp_len(l) {
                Length::Auto => LFb::Auto,
                l => LFb::Length(l),
            },
        },
        justify_content: match cs.justify_content {
            css::JustifyContent::Normal => LJc::Normal,
            css::JustifyContent::FlexStart => LJc::FlexStart,
            css::JustifyContent::FlexEnd => LJc::FlexEnd,
            css::JustifyContent::Center => LJc::Center,
            css::JustifyContent::SpaceBetween => LJc::SpaceBetween,
            css::JustifyContent::SpaceAround => LJc::SpaceAround,
            css::JustifyContent::SpaceEvenly => LJc::SpaceEvenly,
            css::JustifyContent::Stretch => LJc::Stretch,
            css::JustifyContent::Start => LJc::Start,
            css::JustifyContent::End => LJc::End,
            css::JustifyContent::Left => LJc::Left,
            css::JustifyContent::Right => LJc::Right,
        },
        align_items: align_items(cs.align_items),
        align_self: cs.align_self.map(align_items),
        align_content: match cs.align_content {
            css::AlignContent::Normal => LAc::Normal,
            css::AlignContent::FlexStart => LAc::FlexStart,
            css::AlignContent::FlexEnd => LAc::FlexEnd,
            css::AlignContent::Center => LAc::Center,
            css::AlignContent::SpaceBetween => LAc::SpaceBetween,
            css::AlignContent::SpaceAround => LAc::SpaceAround,
            css::AlignContent::SpaceEvenly => LAc::SpaceEvenly,
            css::AlignContent::Stretch => LAc::Stretch,
            css::AlignContent::Start => LAc::Start,
            css::AlignContent::End => LAc::End,
            css::AlignContent::Baseline => LAc::Baseline,
            css::AlignContent::LastBaseline => LAc::LastBaseline,
        },
        order: cs.order,
        row_gap: clamp_len(cs.row_gap),
        column_gap: clamp_len(cs.column_gap),
        border_collapse: match cs.border_collapse {
            css::BorderCollapse::Separate => BorderCollapse::Separate,
            css::BorderCollapse::Collapse => BorderCollapse::Collapse,
        },
        border_spacing: [
            cs.border_spacing.0.clamp(0, MAX_COORD),
            cs.border_spacing.1.clamp(0, MAX_COORD),
        ],
        table_layout: match cs.table_layout {
            css::TableLayout::Auto => TableLayout::Auto,
            css::TableLayout::Fixed => TableLayout::Fixed,
        },
        column_count: cs
            .column_count
            .unwrap_or(0)
            .min(crate::multicol::MAX_COLUMNS),
        column_width: match cs.column_width {
            css::Length::Px(v) => Some(v.clamp(0, MAX_COORD)),
            _ => None,
        },
        column_fill: match cs.column_fill {
            css::ColumnFill::Balance => crate::style::ColumnFill::Balance,
            css::ColumnFill::Auto => crate::style::ColumnFill::Auto,
        },
        caption_side: match cs.caption_side {
            css::CaptionSide::Top => CaptionSide::Top,
            css::CaptionSide::Bottom => CaptionSide::Bottom,
        },
        empty_cells: match cs.empty_cells {
            css::EmptyCells::Show => EmptyCells::Show,
            css::EmptyCells::Hide => EmptyCells::Hide,
        },
        aspect_ratio: AspectRatio {
            auto: cs.aspect_ratio.auto,
            ratio: cs.aspect_ratio.ratio,
        },
        size_keywords: {
            let k = |v: Option<css::SizeKeyword>| {
                v.map(|v| match v {
                    css::SizeKeyword::MinContent => SizeKeyword::MinContent,
                    css::SizeKeyword::MaxContent => SizeKeyword::MaxContent,
                    css::SizeKeyword::FitContent => SizeKeyword::FitContent,
                })
            };
            let s = &cs.size_keywords;
            SizeKeywords {
                width: k(s.width),
                height: k(s.height),
                min_width: k(s.min_width),
                min_height: k(s.min_height),
                max_width: k(s.max_width),
                max_height: k(s.max_height),
            }
        },
        static_block_level: cs.static_block_level,
        justify_items: align_items(cs.justify_items),
        justify_self: cs.justify_self.map(align_items),
        ..LayoutStyle::default()
    }
}

// ---------------------------------------------------------------------------------------------
// Line breaking
// ---------------------------------------------------------------------------------------------

/// [`LineBreaker`] over `resincore_text::line_breaks` (UAX #14 + Thai dictionary).
#[derive(Clone, Copy, Debug, Default)]
pub struct TextBreaker;

/// Layout's break options as `resincore_text`'s.
pub fn text_break_options(opts: &LineBreakOptions) -> text::LineBreakOptions {
    text::LineBreakOptions {
        word_break: match opts.word_break {
            WordBreak::Normal => text::WordBreak::Normal,
            WordBreak::BreakAll => text::WordBreak::BreakAll,
            WordBreak::KeepAll => text::WordBreak::KeepAll,
        },
        line_break: match opts.line_break {
            LineBreakStrictness::Auto => text::LineBreakStrictness::Auto,
            LineBreakStrictness::Loose => text::LineBreakStrictness::Loose,
            LineBreakStrictness::Normal => text::LineBreakStrictness::Normal,
            LineBreakStrictness::Strict => text::LineBreakStrictness::Strict,
            LineBreakStrictness::Anywhere => text::LineBreakStrictness::Anywhere,
        },
    }
}

impl LineBreaker for TextBreaker {
    fn line_breaks(&self, s: &str, opts: &LineBreakOptions, out: &mut Vec<(u32, BreakKind)>) {
        let mut tmp = Vec::new();
        text::line_breaks(s, &text_break_options(opts), &mut tmp);
        out.clear();
        out.extend(tmp.into_iter().map(|(o, k)| {
            (
                o,
                match k {
                    text::BreakKind::Mandatory => BreakKind::Mandatory,
                    text::BreakKind::Allowed => BreakKind::Allowed,
                },
            )
        }));
    }
}

// ---------------------------------------------------------------------------------------------
// Shaping
// ---------------------------------------------------------------------------------------------

/// Longest piece of text (bytes) shaped in one call before adaptive halving. About 1,000 Thai
/// characters: well under the 10,000 lookup applications of `FontLimits` on every font tried.
pub const SHAPE_PIECE_BYTES: usize = 3 * 1024;

/// Most halvings of one piece after a truncated shaping result.
const MAX_HALVINGS: u32 = 16;

/// [`Shaper`] over a `resincore_text::FontSet`.
///
/// Font ids are the ids of the set (layout's `FontId(n)` is `resincore_text::FontId(n)`,
/// synthesis bits included). Font selection is per character
/// ([`resincore_text::FontSet::select`]): the faces the style's `font-family` list matches, in
/// list order, then the set's fallback order for the character's script (the embedded faces
/// last). A weight or style the chosen face lacks sets synthesis bits in the id. The family
/// lists come from [`TextShaper::with_families`]; without them every list is empty.
#[derive(Debug)]
pub struct TextShaper<'a> {
    fonts: &'a FontSet,
    families: Vec<Vec<text::Family>>,
    truncated: Cell<u64>,
    calls: Cell<u64>,
    /// Results kept across box-tree builds (WP-L4), if any.
    cache: Option<&'a ShapeCache>,
}

impl<'a> TextShaper<'a> {
    /// A shaper over `fonts`.
    pub fn new(fonts: &'a FontSet) -> TextShaper<'a> {
        TextShaper {
            fonts,
            families: Vec::new(),
            truncated: Cell::new(0),
            calls: Cell::new(0),
            cache: None,
        }
    }

    /// Keeps shaping and font-fallback results in `cache` and reuses them (WP-L4). The
    /// results are those of a shaper without a cache, bit for bit.
    pub fn with_cache(mut self, cache: &'a ShapeCache) -> TextShaper<'a> {
        self.cache = Some(cache);
        self
    }

    /// Uses `lists` (from [`CssStyles::families`]) for [`FontQuery::family`].
    pub fn with_families(mut self, lists: &[Arc<[FontFamily]>]) -> TextShaper<'a> {
        self.families = lists
            .iter()
            .map(|l| l.iter().map(family).collect())
            .collect();
        self
    }

    /// Faces matched by the family list of `q`.
    fn matched(&self, q: &FontQuery) -> Vec<text::FontId> {
        let mut out = Vec::new();
        if let Some(list) = self.families.get(q.family as usize) {
            self.fonts
                .match_families(list, q.weight, q.italic, &mut out);
        }
        out
    }

    /// The font set.
    pub fn fonts(&self) -> &'a FontSet {
        self.fonts
    }

    /// Pieces whose shaping stayed truncated (`ShapeStats::truncated`) after halving.
    pub fn truncated_runs(&self) -> u64 {
        self.truncated.get()
    }

    /// Calls to `resincore_text::shape` so far (cache hits make none).
    pub fn shape_calls(&self) -> u64 {
        self.calls.get()
    }

    /// Face used for `ch` when the previous character's face is `current`.
    fn font_for_char(
        &self,
        ch: char,
        current: Option<text::FontId>,
        matched: &[text::FontId],
        q: &FontQuery,
    ) -> Option<text::FontId> {
        let cp = ch as u32;
        let script = Script::of_char(ch);
        if let Some(cur) = current {
            // Marks and invisible characters stay with their base; neutral characters stay
            // with the run when its face has them.
            if is_mark_or_invisible(cp) {
                return Some(cur);
            }
            if matches!(script, Script::Common) && self.fonts.covers(cur, ch) {
                return Some(cur);
            }
        }
        self.fonts.select(matched, q.weight, q.italic, script, ch)
    }

    /// Shape `s` (one script) with `font` at `size_px`, appending to `out` with clusters
    /// offset by `base`. Splits long text into pieces (see the module docs).
    fn shape_script_run(
        &self,
        s: &str,
        base: u32,
        font: &text::Font,
        size_px: f32,
        script: Script,
        out: &mut GlyphRun,
    ) {
        // Safe cut points for long runs: break opportunities first, then Thai clusters and
        // grapheme boundaries.
        let (mut breaks, mut fallback) = (Vec::new(), Vec::new());
        if s.len() > SHAPE_PIECE_BYTES {
            let mut lb = Vec::new();
            text::line_breaks(s, &text::LineBreakOptions::default(), &mut lb);
            breaks.extend(lb.iter().map(|b| b.0));
            let mut g = Vec::new();
            text::grapheme_boundaries(s, &mut g);
            let mut t = Vec::new();
            text::thai_clusters(s, &mut t);
            // Inside Thai runs only Thai cluster boundaries are safe (a grapheme boundary can
            // follow a leading vowel); elsewhere grapheme boundaries.
            fallback.extend(t.iter().copied());
            fallback.extend(g.into_iter().filter(|&b| !in_thai_run(s, b)));
            fallback.sort_unstable();
            fallback.dedup();
        }
        let len = s.len() as u32;
        let mut run = text::GlyphRun::new();
        let mut pos = 0u32;
        while pos < len {
            let mut end =
                cut_at_or_before(&breaks, &fallback, pos, pos + SHAPE_PIECE_BYTES as u32, len);
            let mut halvings = 0;
            let truncated = loop {
                let piece = s.get(pos as usize..end as usize).unwrap_or("");
                self.calls.set(self.calls.get() + 1);
                let req = ShapeRequest {
                    text: piece,
                    font,
                    size_px,
                    script,
                    features: &[],
                };
                let stats = match text::shape_with_stats(&req, &mut run) {
                    Ok(st) => st,
                    Err(_) => {
                        run.clear();
                        break false;
                    }
                };
                if !stats.truncated || halvings >= MAX_HALVINGS {
                    break stats.truncated;
                }
                let mid = cut_at_or_before(&breaks, &fallback, pos, pos + (end - pos) / 2, end);
                if mid >= end || mid <= pos {
                    break true;
                }
                end = mid;
                halvings += 1;
            };
            if truncated {
                self.truncated.set(self.truncated.get() + 1);
            }
            let n = run
                .glyphs
                .len()
                .min(run.advances.len())
                .min(run.offsets.len())
                .min(run.clusters.len());
            for i in 0..n {
                out.glyphs.push(run.glyphs[i]);
                out.advances.push(run.advances[i]);
                let (x, y) = run.offsets[i];
                // resincore_text: y down. Layout and paint: y up.
                out.offsets.push((x, y.saturating_neg()));
                out.clusters
                    .push(base.saturating_add(pos).saturating_add(run.clusters[i]));
            }
            pos = end;
        }
    }
}

/// `resincore_css`'s family entry as `resincore_text`'s.
fn family(f: &FontFamily) -> text::Family {
    use text::{Family as F, GenericFamily as G};
    match f {
        FontFamily::Named(n) => F::Named(n.clone()),
        FontFamily::Serif => F::Generic(G::Serif),
        FontFamily::SansSerif => F::Generic(G::SansSerif),
        FontFamily::Monospace => F::Generic(G::Monospace),
        FontFamily::Cursive => F::Generic(G::Cursive),
        FontFamily::Fantasy => F::Generic(G::Fantasy),
        FontFamily::SystemUi => F::Generic(G::SystemUi),
        FontFamily::OtherGeneric => F::Generic(G::Other),
    }
}

/// The largest cut point in `(pos, limit]` (break opportunities preferred), else the smallest
/// fallback point after `pos`, else `len`. Always `> pos` when `pos < len`.
fn cut_at_or_before(breaks: &[u32], fallback: &[u32], pos: u32, limit: u32, len: u32) -> u32 {
    if limit >= len {
        return len;
    }
    let pick = |v: &[u32]| -> Option<u32> {
        let i = v.partition_point(|&b| b <= limit);
        v.get(..i)?.last().copied().filter(|&b| b > pos)
    };
    if let Some(b) = pick(breaks).or_else(|| pick(fallback)) {
        return b;
    }
    let i = fallback.partition_point(|&b| b <= pos);
    fallback.get(i).copied().filter(|&b| b < len).unwrap_or(len)
}

/// True if byte offset `b` of `s` is inside a Thai run (the characters on both sides are
/// Thai), where only Thai cluster boundaries may be cut.
fn in_thai_run(s: &str, b: u32) -> bool {
    let b = b as usize;
    let after = s.get(b..).and_then(|t| t.chars().next());
    let before = s.get(..b).and_then(|t| t.chars().next_back());
    matches!((before, after), (Some(x), Some(y)) if is_thai(x) && is_thai(y))
}

fn is_thai(c: char) -> bool {
    ('\u{0E01}'..='\u{0E5B}').contains(&c)
}

/// Combining marks and default-ignorable characters: they never start a font run.
fn is_mark_or_invisible(cp: u32) -> bool {
    matches!(cp,
        0x0300..=0x036F | 0x0483..=0x0489 | 0x0591..=0x05BD | 0x0E31 | 0x0E33..=0x0E3A
        | 0x0E47..=0x0E4E | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF
        | 0xFE00..=0xFE2F | 0x00AD | 0x180E | 0x200B..=0x200F | 0x202A..=0x202E
        | 0x2060..=0x2064 | 0xFEFF)
}

/// Map each cluster inside a Thai run to the start of its Thai Character Cluster. `bounds` is
/// the output of `resincore_text::thai_clusters` for `s`; clusters are relative to `s` plus
/// `base`. Monotone, so clusters stay non-decreasing.
fn coarsen_thai_clusters(s: &str, base: u32, bounds: &[u32], clusters: &mut [u32]) {
    if bounds.is_empty() {
        return;
    }
    for c in clusters.iter_mut() {
        let rel = c.saturating_sub(base);
        let starts_thai = s
            .get(rel as usize..)
            .and_then(|t| t.chars().next())
            .is_some_and(|ch| is_thai(ch) || is_mark_or_invisible(ch as u32));
        if !starts_thai {
            continue;
        }
        let i = bounds.partition_point(|&b| b <= rel);
        if let Some(&start) = i.checked_sub(1).and_then(|i| bounds.get(i)) {
            *c = base.saturating_add(start);
        }
    }
}

impl Shaper for TextShaper<'_> {
    fn primary_font(&self, font: &FontQuery) -> FontId {
        let matched = self.matched(font);
        FontId(
            self.fonts
                .primary(&matched, font.weight, font.italic)
                .map_or(0, |f| f.0),
        )
    }

    fn split_fonts(&self, s: &str, font: &FontQuery, out: &mut Vec<(u32, FontId)>) {
        let matched = self.matched(font);
        let Some(cache) = self.cache else {
            self.split_uncached(s, &matched, font, out);
            return;
        };
        let key = SplitKey {
            text: s,
            faces: &matched,
            weight: font.weight,
            italic: font.italic,
        };
        if cache.get_split(self.fonts, &key, out) {
            return;
        }
        let start = out.len();
        self.split_uncached(s, &matched, font, out);
        cache.put_split(self.fonts, &key, out.get(start..).unwrap_or(&[]));
    }

    fn metrics(&self, font: FontId, size: i32) -> FontMetrics {
        self.metrics_uncached(font, size)
    }

    fn shape(&self, s: &str, font: FontId, size: i32, out: &mut GlyphRun) {
        let Some(cache) = self.cache else {
            self.shape_uncached(s, font, size, out);
            return;
        };
        if let Some(truncated) = cache.get_shape(self.fonts, s, font, size, out) {
            // A hit reports the pieces the first shaping left truncated again.
            self.truncated
                .set(self.truncated.get().saturating_add(truncated));
            return;
        }
        let before = self.truncated.get();
        self.shape_uncached(s, font, size, out);
        let truncated = self.truncated.get().saturating_sub(before);
        cache.put_shape(self.fonts, s, font, size, out, truncated);
    }
}

impl TextShaper<'_> {
    /// [`Shaper::split_fonts`] without the cache; `matched` is `self.matched(font)`.
    fn split_uncached(
        &self,
        s: &str,
        matched: &[text::FontId],
        font: &FontQuery,
        out: &mut Vec<(u32, FontId)>,
    ) {
        let mut cur: Option<text::FontId> = None;
        for (i, ch) in s.char_indices() {
            let f = self.font_for_char(ch, cur, matched, font);
            if let (Some(c), Some(n)) = (cur, f) {
                if c != n {
                    out.push((i as u32, FontId(c.0)));
                }
            }
            if f.is_some() {
                cur = f;
            }
        }
        if let Some(c) = cur {
            out.push((s.len() as u32, FontId(c.0)));
        }
    }

    fn metrics_uncached(&self, font: FontId, size: i32) -> FontMetrics {
        let Some(f) = self.fonts.get(text::FontId(font.0)) else {
            return FontMetrics {
                ascent: size.max(0) * 3 / 4,
                descent: size.max(0) / 4,
                ..FontMetrics::default()
            };
        };
        let m = f.metrics();
        let size_px = size.clamp(0, MAX_COORD) as f32 / PX as f32;
        let px = |u: i32| m.to_px64(u, size_px);
        let thickness = px(m.underline_thickness).max(1);
        // Ascent, descent and line gap are whole pixels, each rounded on its own, as in
        // Chrome (`SkScalarRoundToScalar` in its `FontMetrics`): line boxes, half-leading and
        // baselines then match Chrome's to the pixel.
        let whole = |v: i32| v.saturating_add(PX / 2).div_euclid(PX).saturating_mul(PX);
        FontMetrics {
            ascent: whole(px(m.ascender)),
            descent: whole(px(m.descender).saturating_neg()),
            line_gap: whole(px(m.line_gap).max(0)),
            // `post.underlinePosition` is the top of the underline, y up.
            underline_offset: px(m.underline_position).saturating_neg(),
            underline_thickness: thickness,
            // No strikeout data in `FontMetrics`: centre the line on half the x-height.
            strikeout_offset: (px(m.x_height) / 2).saturating_add(thickness / 2),
        }
        .sanitized()
    }

    /// [`Shaper::shape`] without the cache.
    fn shape_uncached(&self, s: &str, font: FontId, size: i32, out: &mut GlyphRun) {
        out.clear();
        let Some(f) = self.fonts.get(text::FontId(font.0)) else {
            return;
        };
        if size <= 0 || s.is_empty() {
            return;
        }
        let size_px = size.min(MAX_COORD) as f32 / PX as f32;
        // Control characters shape as spaces (same length, so clusters are unchanged).
        let cleaned;
        let s = if s.chars().any(|c| c.is_control()) {
            cleaned = s
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect::<String>();
            cleaned.as_str()
        } else {
            s
        };
        let mut runs = Vec::new();
        Script::runs(s, &mut runs);
        let mut bounds = Vec::new();
        for &(a, b, script) in &runs {
            let Some(sub) = s.get(a as usize..b as usize) else {
                continue;
            };
            let first = out.clusters.len();
            self.shape_script_run(sub, a, f, size_px, script, out);
            if sub.chars().any(is_thai) {
                text::thai_clusters(sub, &mut bounds);
                coarsen_thai_clusters(sub, a, &bounds, &mut out.clusters[first..]);
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Shaping cache (WP-L4)
// ---------------------------------------------------------------------------------------------

/// Most entries a [`ShapeCache`] holds over its three tables; past it the cache empties.
pub const SHAPE_CACHE_MAX_ENTRIES: usize = 1 << 17;
/// Most bytes (texts plus results, approximately) a [`ShapeCache`] holds; past it the cache
/// empties.
pub const SHAPE_CACHE_MAX_BYTES: usize = 64 << 20;

/// Shaping, font-fallback and line-break results kept across box-tree builds (phase-3 design
/// §6.2, WP-L4), so that rebuilding the box tree after an edit shapes only the changed text.
///
/// A result is stored under everything its computation reads:
///
/// - **Shaping** ([`Shaper::shape`]): the text, the whole [`FontId`] (the face index and the
///   synthesis bits 30/31 of WP-FT, which change the advances of synthetic bold) and the size.
///   The script runs are a function of the text, and [`TextShaper`] shapes without language or
///   features, so nothing else enters.
/// - **Font fallback** ([`Shaper::split_fonts`]): the text, the faces the `font-family` list
///   matched (the list's contents, not its index, which changes with every restyle), the
///   weight and the italic flag.
/// - **Line breaks** ([`CachedBreaker`]): the text and the [`LineBreakOptions`].
///
/// Results depend on the font set too: a cache serves one [`FontSet`], and used with another
/// set (another address or face count) it empties first. Interior mutability: one cache is
/// used by one thread at a time (it is not `Sync`). [`ShapeCache::sweep`] drops what the last
/// build did not use; the size is bounded by [`SHAPE_CACHE_MAX_ENTRIES`] and
/// [`SHAPE_CACHE_MAX_BYTES`].
#[derive(Debug, Default)]
pub struct ShapeCache {
    inner: RefCell<CacheInner>,
}

#[derive(Debug, Default)]
struct CacheInner {
    /// Identity of the font set the shaping and fallback entries belong to.
    fonts: Option<(usize, usize)>,
    /// Current generation; an entry records the generation that last used it.
    generation: u32,
    shapes: HashMap<u64, Vec<ShapeEntry>>,
    splits: HashMap<u64, Vec<SplitEntry>>,
    breaks: HashMap<u64, Vec<BreakEntry>>,
    entries: usize,
    bytes: usize,
    hits: u64,
    misses: u64,
}

#[derive(Debug)]
struct ShapeEntry {
    text: Box<str>,
    font: u32,
    size: i32,
    run: GlyphRun,
    truncated: u64,
    used: u32,
}

#[derive(Debug)]
struct SplitEntry {
    text: Box<str>,
    faces: Box<[u32]>,
    weight: u16,
    italic: bool,
    out: Box<[(u32, FontId)]>,
    used: u32,
}

#[derive(Debug)]
struct BreakEntry {
    text: Box<str>,
    opts: LineBreakOptions,
    out: Box<[(u32, BreakKind)]>,
    used: u32,
}

/// The key of a font-fallback result.
struct SplitKey<'k> {
    text: &'k str,
    faces: &'k [text::FontId],
    weight: u16,
    italic: bool,
}

/// Counters of a [`ShapeCache`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShapeCacheStats {
    /// Entries held.
    pub entries: usize,
    /// Approximate bytes held.
    pub bytes: usize,
    /// Lookups answered from the cache.
    pub hits: u64,
    /// Lookups that computed the result.
    pub misses: u64,
}

fn key_hash(parts: impl Hash) -> u64 {
    // SipHash with fixed keys: the same key always lands in the same bucket.
    let mut h = std::hash::DefaultHasher::new();
    parts.hash(&mut h);
    h.finish()
}

fn shape_bytes(text: &str, run: &GlyphRun) -> usize {
    text.len()
        .saturating_add(run.glyphs.len().saturating_mul(2 + 4 + 8 + 4))
        .saturating_add(96)
}

fn split_bytes(text: &str, runs: usize, faces: usize) -> usize {
    text.len()
        .saturating_add(runs.saturating_mul(8))
        .saturating_add(faces.saturating_mul(4))
        .saturating_add(64)
}

impl CacheInner {
    fn clear(&mut self) {
        self.shapes.clear();
        self.splits.clear();
        self.breaks.clear();
        self.entries = 0;
        self.bytes = 0;
    }

    /// Empty the cache if `fonts` is not the set its entries were made with.
    fn bind(&mut self, fonts: &FontSet) {
        let id = (std::ptr::from_ref(fonts) as usize, fonts.len());
        if self.fonts != Some(id) {
            self.clear();
            self.fonts = Some(id);
        }
    }

    /// Make room for one entry of `bytes`: past a bound the cache empties.
    fn reserve(&mut self, bytes: usize) {
        if self.entries >= SHAPE_CACHE_MAX_ENTRIES
            || self.bytes.saturating_add(bytes) > SHAPE_CACHE_MAX_BYTES
        {
            self.clear();
        }
        self.entries += 1;
        self.bytes = self.bytes.saturating_add(bytes);
    }
}

impl ShapeCache {
    /// An empty cache.
    pub fn new() -> ShapeCache {
        ShapeCache::default()
    }

    /// Drop every entry not used since the previous sweep and start a new generation. Call it
    /// after each box-tree build: text the document no longer has is forgotten.
    pub fn sweep(&self) {
        let Ok(mut c) = self.inner.try_borrow_mut() else {
            return;
        };
        let g = c.generation;
        let (mut entries, mut bytes) = (0usize, 0usize);
        c.shapes.retain(|_, v| {
            v.retain(|e| e.used == g);
            for e in v.iter() {
                entries += 1;
                bytes = bytes.saturating_add(shape_bytes(&e.text, &e.run));
            }
            !v.is_empty()
        });
        c.splits.retain(|_, v| {
            v.retain(|e| e.used == g);
            for e in v.iter() {
                entries += 1;
                bytes = bytes.saturating_add(split_bytes(&e.text, e.out.len(), e.faces.len()));
            }
            !v.is_empty()
        });
        c.breaks.retain(|_, v| {
            v.retain(|e| e.used == g);
            for e in v.iter() {
                entries += 1;
                bytes = bytes.saturating_add(split_bytes(&e.text, e.out.len(), 0));
            }
            !v.is_empty()
        });
        c.entries = entries;
        c.bytes = bytes;
        c.generation = g.wrapping_add(1);
    }

    /// Drop every entry.
    pub fn clear(&self) {
        if let Ok(mut c) = self.inner.try_borrow_mut() {
            c.clear();
        }
    }

    /// Counters.
    pub fn stats(&self) -> ShapeCacheStats {
        self.inner
            .try_borrow()
            .map(|c| ShapeCacheStats {
                entries: c.entries,
                bytes: c.bytes,
                hits: c.hits,
                misses: c.misses,
            })
            .unwrap_or_default()
    }

    /// A [`LineBreaker`] like [`TextBreaker`] that keeps its results here.
    pub fn breaker(&self) -> CachedBreaker<'_> {
        CachedBreaker { cache: self }
    }

    /// Copy the cached shaping of `(s, font, size)` into `out`: the truncated-piece count of
    /// the first shaping, or `None` on a miss.
    fn get_shape(
        &self,
        fonts: &FontSet,
        s: &str,
        font: FontId,
        size: i32,
        out: &mut GlyphRun,
    ) -> Option<u64> {
        let mut c = self.inner.try_borrow_mut().ok()?;
        c.bind(fonts);
        let g = c.generation;
        let h = key_hash((s, font.0, size));
        let hit = c.shapes.get_mut(&h).and_then(|v| {
            let e = v
                .iter_mut()
                .find(|e| &*e.text == s && e.font == font.0 && e.size == size)?;
            e.used = g;
            out.clone_from(&e.run);
            Some(e.truncated)
        });
        if hit.is_some() {
            c.hits += 1;
        } else {
            c.misses += 1;
        }
        hit
    }

    fn put_shape(
        &self,
        fonts: &FontSet,
        s: &str,
        font: FontId,
        size: i32,
        run: &GlyphRun,
        truncated: u64,
    ) {
        let Ok(mut c) = self.inner.try_borrow_mut() else {
            return;
        };
        c.bind(fonts);
        c.reserve(shape_bytes(s, run));
        let g = c.generation;
        let h = key_hash((s, font.0, size));
        c.shapes.entry(h).or_default().push(ShapeEntry {
            text: s.into(),
            font: font.0,
            size,
            run: run.clone(),
            truncated,
            used: g,
        });
    }

    /// Append the cached fallback runs of `key` to `out`; `false` on a miss.
    fn get_split(&self, fonts: &FontSet, key: &SplitKey<'_>, out: &mut Vec<(u32, FontId)>) -> bool {
        let Ok(mut c) = self.inner.try_borrow_mut() else {
            return false;
        };
        c.bind(fonts);
        let g = c.generation;
        let h = split_hash(key);
        let hit = c.splits.get_mut(&h).and_then(|v| {
            let e = v.iter_mut().find(|e| split_matches(e, key))?;
            e.used = g;
            out.extend_from_slice(&e.out);
            Some(())
        });
        if hit.is_some() {
            c.hits += 1;
        } else {
            c.misses += 1;
        }
        hit.is_some()
    }

    fn put_split(&self, fonts: &FontSet, key: &SplitKey<'_>, runs: &[(u32, FontId)]) {
        let Ok(mut c) = self.inner.try_borrow_mut() else {
            return;
        };
        c.bind(fonts);
        c.reserve(split_bytes(key.text, runs.len(), key.faces.len()));
        let g = c.generation;
        let h = split_hash(key);
        c.splits.entry(h).or_default().push(SplitEntry {
            text: key.text.into(),
            faces: key.faces.iter().map(|f| f.0).collect(),
            weight: key.weight,
            italic: key.italic,
            out: runs.into(),
            used: g,
        });
    }
}

fn split_hash(key: &SplitKey<'_>) -> u64 {
    let mut h = std::hash::DefaultHasher::new();
    key.text.hash(&mut h);
    for f in key.faces {
        f.0.hash(&mut h);
    }
    key.weight.hash(&mut h);
    key.italic.hash(&mut h);
    h.finish()
}

fn split_matches(e: &SplitEntry, key: &SplitKey<'_>) -> bool {
    &*e.text == key.text
        && e.weight == key.weight
        && e.italic == key.italic
        && e.faces.len() == key.faces.len()
        && e.faces.iter().zip(key.faces).all(|(a, b)| *a == b.0)
}

/// [`TextBreaker`] with its results kept in a [`ShapeCache`] ([`ShapeCache::breaker`]).
#[derive(Clone, Copy, Debug)]
pub struct CachedBreaker<'a> {
    cache: &'a ShapeCache,
}

impl LineBreaker for CachedBreaker<'_> {
    fn line_breaks(&self, s: &str, opts: &LineBreakOptions, out: &mut Vec<(u32, BreakKind)>) {
        let h = key_hash((s, opts));
        if let Ok(mut c) = self.cache.inner.try_borrow_mut() {
            let g = c.generation;
            let hit = c.breaks.get_mut(&h).and_then(|v| {
                let e = v.iter_mut().find(|e| &*e.text == s && e.opts == *opts)?;
                e.used = g;
                out.clear();
                out.extend_from_slice(&e.out);
                Some(())
            });
            if hit.is_some() {
                c.hits += 1;
                return;
            }
            c.misses += 1;
        }
        TextBreaker.line_breaks(s, opts, out);
        if let Ok(mut c) = self.cache.inner.try_borrow_mut() {
            c.reserve(split_bytes(s, out.len(), 0));
            let g = c.generation;
            c.breaks.entry(h).or_default().push(BreakEntry {
                text: s.into(),
                opts: *opts,
                out: out.as_slice().into(),
                used: g,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cut_points() {
        let br = [10, 20, 30];
        let fb = [1, 2, 3, 15, 25, 35];
        assert_eq!(cut_at_or_before(&br, &fb, 0, 25, 40), 20);
        assert_eq!(cut_at_or_before(&br, &fb, 20, 29, 40), 25);
        assert_eq!(cut_at_or_before(&br, &fb, 0, 50, 40), 40);
        assert_eq!(cut_at_or_before(&[], &[], 0, 5, 40), 40);
        assert_eq!(cut_at_or_before(&[], &[30], 0, 5, 40), 30);
    }

    #[test]
    fn thai_clusters_absorb_leading_vowels() {
        // เก็บ: grapheme clusters are เ | ก็ | บ; the Thai cluster is เก็ | บ (or one cluster).
        let s = "เก็บ";
        let mut b = Vec::new();
        text::thai_clusters(s, &mut b);
        let mut cl = vec![0u32, 3, 3, 9];
        coarsen_thai_clusters(s, 0, &b, &mut cl);
        assert_eq!(cl[0], cl[1], "{b:?} {cl:?}");
        assert!(cl.windows(2).all(|w| w[0] <= w[1]));
    }

    fn shaped(sh: &TextShaper<'_>, s: &str, font: FontId, size: i32) -> GlyphRun {
        let mut out = GlyphRun::default();
        sh.shape(s, font, size, &mut out);
        out
    }

    #[test]
    fn cache_returns_uncached_results() {
        let fonts = FontSet::with_embedded();
        let cache = ShapeCache::new();
        let plain = TextShaper::new(&fonts);
        let cached = TextShaper::new(&fonts).with_cache(&cache);
        let q = FontQuery::default();
        for s in ["Hello, world", "สวัสดีครับ ภาษาไทย", "mixed ไทย text", ""]
        {
            let mut a = Vec::new();
            plain.split_fonts(s, &q, &mut a);
            for _ in 0..2 {
                let mut b = vec![(7, FontId(9))];
                cached.split_fonts(s, &q, &mut b);
                assert_eq!(b.get(1..), Some(&a[..]), "{s:?}");
                for &(_, f) in &a {
                    assert_eq!(
                        shaped(&cached, s, f, 16 * PX),
                        shaped(&plain, s, f, 16 * PX)
                    );
                }
                let opts = LineBreakOptions::default();
                let (mut x, mut y) = (Vec::new(), vec![(1, BreakKind::Allowed)]);
                TextBreaker.line_breaks(s, &opts, &mut x);
                cache.breaker().line_breaks(s, &opts, &mut y);
                assert_eq!(x, y);
            }
        }
        let calls = cached.shape_calls();
        let _ = shaped(&cached, "Hello, world", FontId(0), 16 * PX);
        assert_eq!(cached.shape_calls(), calls, "a hit shapes nothing");
        assert!(cache.stats().hits > 0);
    }

    #[test]
    fn cache_key_has_the_whole_font_id_and_size() {
        let fonts = FontSet::with_embedded();
        let cache = ShapeCache::new();
        let sh = TextShaper::new(&fonts).with_cache(&cache);
        let base = FontId(0);
        let bold = FontId(text::FontId::SYNTHETIC_BOLD);
        let italic = FontId(text::FontId::SYNTHETIC_ITALIC);
        for f in [base, bold, italic] {
            let _ = shaped(&sh, "abc", f, 16 * PX);
        }
        let _ = shaped(&sh, "abc", base, 17 * PX);
        let s = cache.stats();
        assert_eq!((s.entries, s.misses, s.hits), (4, 4, 0));
        let _ = shaped(&sh, "abc", bold, 16 * PX);
        assert_eq!(cache.stats().hits, 1);
    }

    #[test]
    fn cache_sweeps_unused_entries_and_follows_the_font_set() {
        let fonts = FontSet::with_embedded();
        let cache = ShapeCache::new();
        {
            let sh = TextShaper::new(&fonts).with_cache(&cache);
            let _ = shaped(&sh, "one", FontId(0), 16 * PX);
            let _ = shaped(&sh, "two", FontId(0), 16 * PX);
            cache.sweep();
            assert_eq!(cache.stats().entries, 2);
            let _ = shaped(&sh, "one", FontId(0), 16 * PX);
            cache.sweep();
            assert_eq!(
                cache.stats().entries,
                1,
                "\"two\" was not used since the last sweep"
            );
        }
        // Another font set: nothing from the first one is served.
        let other = FontSet::with_embedded();
        let sh = TextShaper::new(&other).with_cache(&cache);
        let hits = cache.stats().hits;
        let _ = shaped(&sh, "one", FontId(0), 16 * PX);
        assert_eq!(cache.stats().hits, hits);
        cache.clear();
        assert_eq!(cache.stats().entries, 0);
    }
}
