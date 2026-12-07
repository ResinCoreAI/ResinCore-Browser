//! The style adapter: [`LayoutStyle`] holds the phase-2 properties layout reads (phase-2
//! design §4), and [`StyleSource`] supplies them per DOM node.
//!
//! WP-I implements [`StyleSource`] on top of `patina_css::Styles` (see the crate docs). Every
//! length is fixed-point 1/64 px, as in `ComputedStyle`.

use patina_dom::NodeId;

use crate::geom::{PX, mul_div};

/// A style group id. Box fragments carry the id the [`StyleSource`] returned, so paint can look
/// the style up again (in `patina_css::Styles` or with [`crate::FragmentTree::style`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StyleId(pub u32);

impl StyleId {
    /// Anonymous boxes (CSS 2.1 §9.2.1.1) and the initial containing block: nothing to paint.
    pub const ANONYMOUS: StyleId = StyleId(u32::MAX);
}

/// A computed length.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Length {
    /// Absolute length in 1/64 px.
    Px(i32),
    /// Percentage in 1/64 percent (`6400` = 100%).
    Percent(i32),
    /// `auto` (for `max-width`/`max-height`: `none`; for `min-*`: 0).
    #[default]
    Auto,
}

impl Length {
    /// `n` CSS pixels.
    pub const fn px(n: i32) -> Length {
        Length::Px(n * PX)
    }

    /// `n` percent.
    pub const fn percent(n: i32) -> Length {
        Length::Percent(n * 64)
    }

    /// Resolve against `base`; `auto` gives `None`.
    pub fn resolve(self, base: i32) -> Option<i32> {
        match self {
            Length::Px(v) => Some(v),
            Length::Percent(p) => Some(mul_div(base, p, 6400)),
            Length::Auto => None,
        }
    }

    /// Resolve against `base`, `auto` = 0.
    pub fn resolve_or_zero(self, base: i32) -> i32 {
        self.resolve(base).unwrap_or(0)
    }

    /// Resolve against an optional base: a percentage of an unknown base is `None`.
    pub fn resolve_opt(self, base: Option<i32>) -> Option<i32> {
        match (self, base) {
            (Length::Px(v), _) => Some(v),
            (Length::Percent(p), Some(b)) => Some(mul_div(b, p, 6400)),
            _ => None,
        }
    }

    /// `true` for `auto`.
    pub fn is_auto(self) -> bool {
        matches!(self, Length::Auto)
    }
}

/// `display` (phase 2 set; other values compute to `Block`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Display {
    /// `block` (and every value phase 2 does not lay out, such as `table`).
    Block,
    /// `inline`.
    #[default]
    Inline,
    /// `inline-block`.
    InlineBlock,
    /// `list-item`.
    ListItem,
    /// `none`.
    None,
}

/// `position`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Position {
    /// `static`.
    #[default]
    Static,
    /// `relative`.
    Relative,
    /// `absolute`.
    Absolute,
    /// `fixed` (laid out like `absolute` against the initial containing block).
    Fixed,
}

/// `float`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Float {
    /// `none`.
    #[default]
    None,
    /// `left`.
    Left,
    /// `right`.
    Right,
}

/// `clear`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Clear {
    /// `none`.
    #[default]
    None,
    /// `left`.
    Left,
    /// `right`.
    Right,
    /// `both`.
    Both,
}

/// `box-sizing`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum BoxSizing {
    /// `content-box`.
    #[default]
    ContentBox,
    /// `border-box`.
    BorderBox,
}

/// `overflow` (phase 2: anything but `visible` clips).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Overflow {
    /// `visible`.
    #[default]
    Visible,
    /// `hidden` (also `scroll`/`auto`/`clip` in phase 2).
    Hidden,
}

/// `visibility`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Visibility {
    /// `visible`.
    #[default]
    Visible,
    /// `hidden`.
    Hidden,
    /// `collapse` (same as `hidden` outside tables).
    Collapse,
}

/// `border-*-style` (only `solid` is drawn in phase 2; `none`/`hidden` make the width 0).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum BorderStyle {
    /// `none` or `hidden`.
    #[default]
    None,
    /// `solid`.
    Solid,
    /// Any other style (keeps its width; paint decides how to draw it).
    Other,
}

/// `text-align` (`start` maps to `Left` in phase 2, which is left-to-right only).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum TextAlign {
    /// `left` / `start`.
    #[default]
    Left,
    /// `right` / `end`.
    Right,
    /// `center`.
    Center,
    /// `justify`.
    Justify,
}

/// `white-space`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum WhiteSpace {
    /// `normal`.
    #[default]
    Normal,
    /// `pre`.
    Pre,
    /// `nowrap`.
    Nowrap,
    /// `pre-wrap`.
    PreWrap,
    /// `pre-line`.
    PreLine,
}

impl WhiteSpace {
    /// Spaces and tabs collapse.
    pub fn collapses_spaces(self) -> bool {
        matches!(
            self,
            WhiteSpace::Normal | WhiteSpace::Nowrap | WhiteSpace::PreLine
        )
    }

    /// Newlines are kept as forced breaks.
    pub fn keeps_newlines(self) -> bool {
        matches!(
            self,
            WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::PreLine
        )
    }

    /// Lines may wrap at soft break opportunities.
    pub fn wraps(self) -> bool {
        matches!(
            self,
            WhiteSpace::Normal | WhiteSpace::PreWrap | WhiteSpace::PreLine
        )
    }
}

/// `word-break`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum WordBreak {
    /// `normal`.
    #[default]
    Normal,
    /// `break-all`.
    BreakAll,
    /// `keep-all`.
    KeepAll,
}

/// `overflow-wrap`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum OverflowWrap {
    /// `normal`.
    #[default]
    Normal,
    /// `break-word`.
    BreakWord,
    /// `anywhere`.
    Anywhere,
}

/// `line-break`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum LineBreakStrictness {
    /// `auto`.
    #[default]
    Auto,
    /// `loose`.
    Loose,
    /// `normal`.
    Normal,
    /// `strict`.
    Strict,
    /// `anywhere`.
    Anywhere,
}

/// `list-style-type` (phase 2 set; `circle`/`square` may map to `Disc`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum ListStyleType {
    /// `none`.
    None,
    /// `disc`.
    #[default]
    Disc,
    /// `decimal`.
    Decimal,
    /// `thai`.
    Thai,
}

/// `line-height`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum LineHeight {
    /// `normal`: ascent + descent + line gap of each font actually used.
    #[default]
    Normal,
    /// A number, fixed-point 1/64 (`96` = 1.5).
    Number(i32),
    /// A length in 1/64 px (percentages are computed to this by the cascade).
    Px(i32),
}

/// `text-decoration-line` (phase 2: underline and line-through).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct DecorationLines {
    /// `underline`.
    pub underline: bool,
    /// `line-through`.
    pub line_through: bool,
}

impl DecorationLines {
    /// No line.
    pub const NONE: DecorationLines = DecorationLines {
        underline: false,
        line_through: false,
    };

    /// `true` when at least one line is set.
    pub fn any(self) -> bool {
        self.underline || self.line_through
    }
}

/// An sRGB color with alpha, 8 bits per channel (not premultiplied).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Rgba {
    /// Red.
    pub r: u8,
    /// Green.
    pub g: u8,
    /// Blue.
    pub b: u8,
    /// Alpha (255 = opaque).
    pub a: u8,
}

impl Rgba {
    /// Opaque black.
    pub const BLACK: Rgba = Rgba::new(0, 0, 0, 255);
    /// Fully transparent.
    pub const TRANSPARENT: Rgba = Rgba::new(0, 0, 0, 0);

    /// Build a color.
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Rgba {
        Rgba { r, g, b, a }
    }
}

/// The font properties shaping needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FontQuery {
    /// Opaque family-list key: the [`StyleSource`] produces it and the [`crate::Shaper`]
    /// interprets it (WP-I makes both agree, e.g. an index into an interned family list).
    pub family: u32,
    /// Font size in 1/64 px.
    pub size: i32,
    /// `font-weight` (100–900).
    pub weight: u16,
    /// `font-style: italic` or `oblique`.
    pub italic: bool,
}

impl Default for FontQuery {
    fn default() -> Self {
        Self {
            family: 0,
            size: 16 * PX,
            weight: 400,
            italic: false,
        }
    }
}

/// Phase-2 properties layout reads, as computed values (phase-2 design §4).
///
/// Sides are `[top, right, bottom, left]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LayoutStyle {
    /// `display`.
    pub display: Display,
    /// `position`.
    pub position: Position,
    /// `top`, `right`, `bottom`, `left`.
    pub inset: [Length; 4],
    /// `float`.
    pub float: Float,
    /// `clear`.
    pub clear: Clear,
    /// `width`.
    pub width: Length,
    /// `height`.
    pub height: Length,
    /// `min-width` (`Auto` = 0).
    pub min_width: Length,
    /// `min-height` (`Auto` = 0).
    pub min_height: Length,
    /// `max-width` (`Auto` = none).
    pub max_width: Length,
    /// `max-height` (`Auto` = none).
    pub max_height: Length,
    /// `margin-*`.
    pub margin: [Length; 4],
    /// `padding-*` (`Auto` = 0).
    pub padding: [Length; 4],
    /// `border-*-width` in 1/64 px (ignored where the style is `None`).
    pub border_width: [i32; 4],
    /// `border-*-style`.
    pub border_style: [BorderStyle; 4],
    /// `border-*-color`.
    pub border_color: [Rgba; 4],
    /// `box-sizing`.
    pub box_sizing: BoxSizing,
    /// `color`.
    pub color: Rgba,
    /// `background-color`.
    pub background_color: Rgba,
    /// `font-family`, `font-size`, `font-weight`, `font-style`.
    pub font: FontQuery,
    /// `line-height`.
    pub line_height: LineHeight,
    /// `text-align`.
    pub text_align: TextAlign,
    /// `text-indent`.
    pub text_indent: Length,
    /// `text-decoration-line`.
    pub text_decoration: DecorationLines,
    /// `white-space`.
    pub white_space: WhiteSpace,
    /// `word-break`.
    pub word_break: WordBreak,
    /// `overflow-wrap`.
    pub overflow_wrap: OverflowWrap,
    /// `line-break`.
    pub line_break: LineBreakStrictness,
    /// `list-style-type`.
    pub list_style_type: ListStyleType,
    /// `visibility`.
    pub visibility: Visibility,
    /// `overflow`.
    pub overflow: Overflow,
}

impl Default for LayoutStyle {
    /// CSS initial values (with `font-size: 16px`).
    fn default() -> Self {
        Self {
            display: Display::Inline,
            position: Position::Static,
            inset: [Length::Auto; 4],
            float: Float::None,
            clear: Clear::None,
            width: Length::Auto,
            height: Length::Auto,
            min_width: Length::Auto,
            min_height: Length::Auto,
            max_width: Length::Auto,
            max_height: Length::Auto,
            margin: [Length::Px(0); 4],
            padding: [Length::Px(0); 4],
            border_width: [0; 4],
            border_style: [BorderStyle::None; 4],
            border_color: [Rgba::BLACK; 4],
            box_sizing: BoxSizing::ContentBox,
            color: Rgba::BLACK,
            background_color: Rgba::TRANSPARENT,
            font: FontQuery::default(),
            line_height: LineHeight::Normal,
            text_align: TextAlign::Left,
            text_indent: Length::Px(0),
            text_decoration: DecorationLines::NONE,
            white_space: WhiteSpace::Normal,
            word_break: WordBreak::Normal,
            overflow_wrap: OverflowWrap::Normal,
            line_break: LineBreakStrictness::Auto,
            list_style_type: ListStyleType::Disc,
            visibility: Visibility::Visible,
            overflow: Overflow::Visible,
        }
    }
}

impl LayoutStyle {
    /// The style of an anonymous box inside a box with style `self`: inherited properties are
    /// copied, the others take their initial values (CSS 2.1 §9.2.1.1). `display` is `Block`.
    pub fn anonymous_child(&self) -> LayoutStyle {
        LayoutStyle {
            display: Display::Block,
            color: self.color,
            font: self.font,
            line_height: self.line_height,
            text_align: self.text_align,
            text_indent: self.text_indent,
            white_space: self.white_space,
            word_break: self.word_break,
            overflow_wrap: self.overflow_wrap,
            line_break: self.line_break,
            list_style_type: self.list_style_type,
            visibility: self.visibility,
            ..LayoutStyle::default()
        }
    }

    /// Used border widths: 0 where the style is `None`, never negative.
    pub fn used_border(&self) -> [i32; 4] {
        let mut out = [0; 4];
        for (i, o) in out.iter_mut().enumerate() {
            if self.border_style[i] != BorderStyle::None {
                *o = self.border_width[i].clamp(0, crate::geom::MAX_COORD);
            }
        }
        out
    }

    /// `true` if `overflow` is not `visible`.
    pub fn clips(&self) -> bool {
        self.overflow != Overflow::Visible
    }

    /// `true` for `position: absolute` or `fixed`.
    pub fn is_out_of_flow_positioned(&self) -> bool {
        matches!(self.position, Position::Absolute | Position::Fixed)
    }

    /// `true` unless `position: static`.
    pub fn is_positioned(&self) -> bool {
        self.position != Position::Static
    }
}

/// Supplies computed styles to layout.
///
/// Layout asks for a node's style group with [`style_id`](Self::style_id), then converts each
/// distinct group once with [`layout_style`](Self::layout_style). Text nodes use the style of
/// their parent element; layout never asks for them.
pub trait StyleSource {
    /// Style group of element `node`; `None` = not rendered (treated as `display: none`).
    fn style_id(&self, node: NodeId) -> Option<StyleId>;
    /// The phase-2 properties of group `id`; `None` = not rendered.
    fn layout_style(&self, id: StyleId) -> Option<LayoutStyle>;
}
