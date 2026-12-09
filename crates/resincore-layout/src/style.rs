//! The style adapter: [`LayoutStyle`] holds the phase-2 properties layout reads (phase-2
//! design §4), and [`StyleSource`] supplies them per DOM node.
//!
//! WP-I implements [`StyleSource`] on top of `resincore_css::Styles` (see the crate docs). Every
//! length is fixed-point 1/64 px, as in `ComputedStyle`.

use resincore_dom::NodeId;

use crate::geom::{PX, mul_div};

/// A style group id. Box fragments carry the id the [`StyleSource`] returned, so paint can look
/// the style up again (in `resincore_css::Styles` or with [`crate::FragmentTree::style`]).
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
    /// `calc()` with both parts: 1/64 px plus 1/64 percent.
    Calc(i32, i32),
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
            Length::Calc(v, p) => Some(crate::geom::add(v, mul_div(base, p, 6400))),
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
            (Length::Calc(v, p), Some(b)) => Some(crate::geom::add(v, mul_div(b, p, 6400))),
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
    /// `collapse` (same as `hidden` outside tables and flex items).
    Collapse,
}

/// `border-*-style` (only `solid` is drawn in phase 2; `none`/`hidden` make the width 0).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum BorderStyle {
    /// `none`.
    #[default]
    None,
    /// `hidden`: like `none`, except that in the collapsing border model it suppresses
    /// every other border at its edge (CSS 2.1 §17.6.2.1).
    Hidden,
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

/// The translation of a box's used transform (modern-css design §7): per axis, an absolute
/// part (1/64 px) and parts relative to the border box width and height (1/64 %).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Translation {
    /// `[px, % of width, % of height]` along x.
    pub x: [i32; 3],
    /// `[px, % of width, % of height]` along y.
    pub y: [i32; 3],
}

impl Translation {
    /// The offset `(dx, dy)` in 1/64 px of a `w` x `h` border box.
    pub fn resolve(&self, w: i32, h: i32) -> (i32, i32) {
        let r = |v: [i32; 3]| {
            let s = i64::from(v[0])
                + i64::from(w) * i64::from(v[1]) / 6400
                + i64::from(h) * i64::from(v[2]) / 6400;
            crate::geom::clamp(s)
        };
        (r(self.x), r(self.y))
    }
}

/// `text-wrap-style` (CSS Text 4 §6.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum TextWrapStyle {
    /// `auto` (and `stable`): greedy line breaking.
    #[default]
    Auto,
    /// `balance`: the narrowest line width that keeps the line count, for blocks of at most
    /// [`crate::inline::BALANCE_MAX_LINES`] lines.
    Balance,
    /// `pretty`: greedy, but a last line of a single word takes a second one along when that
    /// keeps the line count.
    Pretty,
}

/// `text-transform` (modern-css design §6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum TextTransform {
    /// `none`.
    #[default]
    None,
    /// `uppercase`.
    Uppercase,
    /// `lowercase`.
    Lowercase,
    /// `capitalize`.
    Capitalize,
}

impl TextTransform {
    /// `c` after the transform; `prev_alnum` says whether the character before it is a
    /// letter or digit (for `capitalize`). A mapping that changes the UTF-8 length or
    /// yields several characters is skipped, so paragraph offsets still match the DOM.
    pub fn apply(self, c: char, prev_alnum: bool) -> char {
        fn single(mut it: impl Iterator<Item = char>, c: char) -> char {
            match (it.next(), it.next()) {
                (Some(m), None) if m.len_utf8() == c.len_utf8() => m,
                _ => c,
            }
        }
        match self {
            TextTransform::None => c,
            TextTransform::Uppercase => single(c.to_uppercase(), c),
            TextTransform::Lowercase => single(c.to_lowercase(), c),
            TextTransform::Capitalize if !prev_alnum => single(c.to_uppercase(), c),
            TextTransform::Capitalize => c,
        }
    }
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

// ---------------------------------------------------------------------------------------------
// Phase 3 (phase-3 design §6.1; WP-L0): layout's copies of the new computed values. The
// phase-2 fields above keep their meaning; WP-L1/L2/L3 read these.

/// What kind of formatting context a box establishes for its contents (what [`Display`]
/// drops). `display: flex` is `Display::Block` + `DisplayInside::Flex`; `inline-table` is
/// `Display::InlineBlock` + `DisplayInside::Table`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum DisplayInside {
    /// Block/inline flow (also ruby and `grid`, which phase 3 lays out as flow).
    #[default]
    Flow,
    /// `flow-root`.
    FlowRoot,
    /// `flex`, `inline-flex`.
    Flex,
    /// `grid`, `inline-grid` (laid out as flow in phase 3).
    Grid,
    /// `table`, `inline-table`.
    Table,
    /// `table-row-group`.
    TableRowGroup,
    /// `table-header-group`.
    TableHeaderGroup,
    /// `table-footer-group`.
    TableFooterGroup,
    /// `table-row`.
    TableRow,
    /// `table-cell`.
    TableCell,
    /// `table-column-group`.
    TableColumnGroup,
    /// `table-column`.
    TableColumn,
    /// `table-caption`.
    TableCaption,
    /// `contents` (laid out as a block, as in phase 2).
    Contents,
}

/// `overflow-x` / `overflow-y` (the full value; [`Overflow`] is the phase-2 reduction).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum OverflowAxis {
    /// `visible`.
    #[default]
    Visible,
    /// `hidden`.
    Hidden,
    /// `clip`.
    Clip,
    /// `scroll`.
    Scroll,
    /// `auto`.
    Auto,
}

/// `vertical-align`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum VerticalAlign {
    /// `baseline`.
    #[default]
    Baseline,
    /// `sub`.
    Sub,
    /// `super`.
    Super,
    /// `text-top`.
    TextTop,
    /// `text-bottom`.
    TextBottom,
    /// `middle`.
    Middle,
    /// `top`.
    Top,
    /// `bottom`.
    Bottom,
    /// A length (`Px`) or a percentage of the box's own line height (`Percent`); never `Auto`.
    Length(Length),
}

/// `flex-direction`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum FlexDirection {
    /// `row`.
    #[default]
    Row,
    /// `row-reverse`.
    RowReverse,
    /// `column`.
    Column,
    /// `column-reverse`.
    ColumnReverse,
}

/// `flex-wrap`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum FlexWrap {
    /// `nowrap`.
    #[default]
    Nowrap,
    /// `wrap`.
    Wrap,
    /// `wrap-reverse`.
    WrapReverse,
}

/// `flex-basis`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum FlexBasis {
    /// `auto`.
    #[default]
    Auto,
    /// `content`.
    Content,
    /// `min-content`.
    MinContent,
    /// `max-content`.
    MaxContent,
    /// `fit-content`.
    FitContent,
    /// A non-negative length or percentage (never `Length::Auto`).
    Length(Length),
}

/// `justify-content`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[allow(missing_docs)]
pub enum JustifyContent {
    /// `normal` (= `flex-start` for flex containers).
    #[default]
    Normal,
    FlexStart,
    FlexEnd,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
    /// `stretch` (= `flex-start` for flex containers).
    Stretch,
    Start,
    End,
    Left,
    Right,
}

/// `align-items`, and `align-self` other than `auto`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[allow(missing_docs)]
pub enum AlignItems {
    /// `normal` (= `stretch` for flex items).
    #[default]
    Normal,
    Stretch,
    FlexStart,
    FlexEnd,
    Center,
    /// `baseline` / `first baseline`.
    Baseline,
    /// `last baseline`.
    LastBaseline,
    Start,
    End,
    SelfStart,
    SelfEnd,
}

/// `align-content`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[allow(missing_docs)]
pub enum AlignContent {
    /// `normal` (= `stretch` for flex containers).
    #[default]
    Normal,
    FlexStart,
    FlexEnd,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
    Stretch,
    Start,
    End,
    /// `baseline` / `first baseline`.
    Baseline,
    /// `last baseline`.
    LastBaseline,
}

/// `border-collapse`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum BorderCollapse {
    /// `separate`.
    #[default]
    Separate,
    /// `collapse`.
    Collapse,
}

/// `column-fill` (CSS Multi-column 1 §7.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum ColumnFill {
    /// `balance`.
    #[default]
    Balance,
    /// `auto`.
    Auto,
}

/// `table-layout`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum TableLayout {
    /// `auto`.
    #[default]
    Auto,
    /// `fixed`.
    Fixed,
}

/// `caption-side`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum CaptionSide {
    /// `top`.
    #[default]
    Top,
    /// `bottom`.
    Bottom,
}

/// `empty-cells`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum EmptyCells {
    /// `show`.
    #[default]
    Show,
    /// `hide`.
    Hide,
}

/// An intrinsic size keyword as the value of a sizing property (CSS Sizing 3 §3.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SizeKeyword {
    /// `min-content`.
    MinContent,
    /// `max-content`.
    MaxContent,
    /// `fit-content`.
    FitContent,
}

/// Sizing properties whose value is an intrinsic size keyword; the matching [`Length`] field
/// of [`LayoutStyle`] is `Auto`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SizeKeywords {
    /// `width`.
    pub width: Option<SizeKeyword>,
    /// `height`.
    pub height: Option<SizeKeyword>,
    /// `min-width`.
    pub min_width: Option<SizeKeyword>,
    /// `min-height`.
    pub min_height: Option<SizeKeyword>,
    /// `max-width`.
    pub max_width: Option<SizeKeyword>,
    /// `max-height`.
    pub max_height: Option<SizeKeyword>,
}

/// `aspect-ratio`: the preferred ratio as two positive integers in 1/1024 units (`16 / 9` is
/// `(16384, 9216)`), and whether `auto` was given (a replaced element then prefers its
/// natural ratio). The initial value is `auto` with no ratio.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AspectRatio {
    /// `auto` was given.
    pub auto: bool,
    /// The preferred ratio (width, height).
    pub ratio: Option<(u32, u32)>,
}

impl Default for AspectRatio {
    fn default() -> Self {
        AspectRatio {
            auto: true,
            ratio: None,
        }
    }
}

/// Scale of [`LayoutStyle::flex_grow`] / [`LayoutStyle::flex_shrink`]: `1024` = 1.0.
pub const FLEX_FACTOR_SCALE: i32 = 1024;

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
    /// `text-transform`.
    pub text_transform: TextTransform,
    /// `text-wrap-style` (inherited).
    pub text_wrap_style: TextWrapStyle,
    /// `letter-spacing` (1/64 px), added after every character.
    pub letter_spacing: i32,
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
    /// `overflow` (phase 2: `Hidden` when both axes have the same non-`visible` value).
    pub overflow: Overflow,

    // ------------------------------------------------------------ phase 3 (WP-L0)
    /// Inner display type ([`DisplayInside`]).
    pub display_inside: DisplayInside,
    /// `position: sticky` (`position` is `Relative` for these boxes, the phase-2 behavior).
    pub sticky: bool,
    /// `overflow-x` (computed: never `Visible`/`Clip` next to a scrolling axis).
    pub overflow_x: OverflowAxis,
    /// `overflow-y`.
    pub overflow_y: OverflowAxis,
    /// `z-index`: `None` is `auto`.
    pub z_index: Option<i32>,
    /// `opacity` as alpha: 255 = 1.0; any value below 1.0 is at most 254.
    pub opacity: u8,
    /// The box has a transform other than the identity: it is a stacking context. Only the
    /// transform's translation moves the box ([`LayoutStyle::translation`]); a transform
    /// that flattens the box (`scale(0)`) shows as `opacity: 0`.
    pub transformed: bool,
    /// Translation of the used transform, about the default `transform-origin` (the border
    /// box center, which only the translation moves).
    pub translation: Translation,
    /// `vertical-align`.
    pub vertical_align: VerticalAlign,
    /// `text-decoration-color` (`currentcolor` already resolved).
    pub text_decoration_color: Rgba,
    /// `flex-direction`.
    pub flex_direction: FlexDirection,
    /// `flex-wrap`.
    pub flex_wrap: FlexWrap,
    /// `flex-grow` in [`FLEX_FACTOR_SCALE`] units, `0..=2^24` (multiply in `i64`).
    pub flex_grow: i32,
    /// `flex-shrink` in [`FLEX_FACTOR_SCALE`] units, `0..=2^24` (initial `1024`).
    pub flex_shrink: i32,
    /// `flex-basis`.
    pub flex_basis: FlexBasis,
    /// `justify-content`.
    pub justify_content: JustifyContent,
    /// `align-items`.
    pub align_items: AlignItems,
    /// `align-self`: `None` is `auto`.
    pub align_self: Option<AlignItems>,
    /// `align-content`.
    pub align_content: AlignContent,
    /// `order`.
    pub order: i32,
    /// `row-gap`: `Auto` is `normal`.
    pub row_gap: Length,
    /// `column-gap`: `Auto` is `normal`.
    pub column_gap: Length,
    /// `border-collapse`.
    pub border_collapse: BorderCollapse,
    /// `border-spacing` `[horizontal, vertical]` in 1/64 px, `0..=MAX_COORD`.
    pub border_spacing: [i32; 2],
    /// `table-layout`.
    pub table_layout: TableLayout,
    /// `column-count`: 0 is `auto`, else `1..=1000` (multi-column layout).
    pub column_count: u32,
    /// `column-width` in 1/64 px, `None` for `auto`.
    pub column_width: Option<i32>,
    /// `column-fill`.
    pub column_fill: ColumnFill,
    /// `caption-side`.
    pub caption_side: CaptionSide,
    /// `empty-cells`.
    pub empty_cells: EmptyCells,
    /// `aspect-ratio`.
    pub aspect_ratio: AspectRatio,
    /// Intrinsic size keywords of the sizing properties (phase 3, WP-L2b).
    pub size_keywords: SizeKeywords,
    /// An absolutely positioned box that was block-level before blockification: its static
    /// position is that of a block box (phase 3, WP-L2b).
    pub static_block_level: bool,
    /// `justify-items` (grid containers; modern-css design §4).
    pub justify_items: AlignItems,
    /// `justify-self`: `None` is `auto` (grid items).
    pub justify_self: Option<AlignItems>,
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
            text_transform: TextTransform::None,
            text_wrap_style: TextWrapStyle::Auto,
            letter_spacing: 0,
            word_break: WordBreak::Normal,
            overflow_wrap: OverflowWrap::Normal,
            line_break: LineBreakStrictness::Auto,
            list_style_type: ListStyleType::Disc,
            visibility: Visibility::Visible,
            overflow: Overflow::Visible,
            display_inside: DisplayInside::Flow,
            sticky: false,
            overflow_x: OverflowAxis::Visible,
            overflow_y: OverflowAxis::Visible,
            z_index: None,
            opacity: 255,
            transformed: false,
            translation: Translation {
                x: [0; 3],
                y: [0; 3],
            },
            vertical_align: VerticalAlign::Baseline,
            text_decoration_color: Rgba::BLACK,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Nowrap,
            flex_grow: 0,
            flex_shrink: FLEX_FACTOR_SCALE,
            flex_basis: FlexBasis::Auto,
            justify_content: JustifyContent::Normal,
            align_items: AlignItems::Normal,
            align_self: None,
            align_content: AlignContent::Normal,
            order: 0,
            row_gap: Length::Auto,
            column_gap: Length::Auto,
            border_collapse: BorderCollapse::Separate,
            border_spacing: [0; 2],
            table_layout: TableLayout::Auto,
            column_count: 0,
            column_width: None,
            column_fill: ColumnFill::Balance,
            caption_side: CaptionSide::Top,
            empty_cells: EmptyCells::Show,
            aspect_ratio: AspectRatio::default(),
            size_keywords: SizeKeywords::default(),
            static_block_level: false,
            justify_items: AlignItems::Normal,
            justify_self: None,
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
            text_transform: self.text_transform,
            text_wrap_style: self.text_wrap_style,
            letter_spacing: self.letter_spacing,
            word_break: self.word_break,
            overflow_wrap: self.overflow_wrap,
            line_break: self.line_break,
            list_style_type: self.list_style_type,
            visibility: self.visibility,
            border_collapse: self.border_collapse,
            border_spacing: self.border_spacing,
            caption_side: self.caption_side,
            empty_cells: self.empty_cells,
            text_decoration_color: self.color,
            ..LayoutStyle::default()
        }
    }

    /// Used border widths: 0 where the style is `None` or `Hidden`, never negative.
    pub fn used_border(&self) -> [i32; 4] {
        let mut out = [0; 4];
        for (i, o) in out.iter_mut().enumerate() {
            if !matches!(
                self.border_style[i],
                BorderStyle::None | BorderStyle::Hidden
            ) {
                *o = self.border_width[i].clamp(0, crate::geom::MAX_COORD);
            }
        }
        out
    }

    /// `true` if `overflow` is not `visible` on some axis (`overflow`, or `overflow-x` /
    /// `overflow-y` for values that differ per axis).
    pub fn clips(&self) -> bool {
        self.overflow != Overflow::Visible
            || self.overflow_x != OverflowAxis::Visible
            || self.overflow_y != OverflowAxis::Visible
    }

    /// `true` for `position: absolute` or `fixed`.
    pub fn is_out_of_flow_positioned(&self) -> bool {
        matches!(self.position, Position::Absolute | Position::Fixed)
    }

    /// `true` unless `position: static`.
    pub fn is_positioned(&self) -> bool {
        self.position != Position::Static
    }

    /// `true` for a multi-column container: `column-count` or `column-width` is not `auto`
    /// (CSS Multi-column 1 §2). Only block containers lay out as one (`multicol`).
    pub fn is_multicol(&self) -> bool {
        self.column_count > 0 || self.column_width.is_some()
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
    /// The grid properties of group `id` (modern-css design §4), `None` when they all have
    /// their initial values.
    fn grid_spec(&self, id: StyleId) -> Option<std::sync::Arc<crate::GridSpec>> {
        let _ = id;
        None
    }
    /// Backgrounds, shadows and corner radii of group `id` for paint (modern-css design §5),
    /// `None` when it has none.
    fn box_decor(&self, id: StyleId) -> Option<std::sync::Arc<resincore_css::decor::BoxDecor>> {
        let _ = id;
        None
    }
    /// The styles already map the `width`/`height` attributes of replaced elements (HTML
    /// presentational hints: `width`, `height` and `aspect-ratio: auto w / h`), so layout
    /// must not read the attributes again: an author `height: auto` has overridden them.
    /// `false` (the default) keeps the phase-2 behaviour of sizing from the attributes.
    fn maps_size_attributes(&self) -> bool {
        false
    }
    /// The `::before` (`after == false`) or `::after` box of element `node`: its style group
    /// and its `content` text. `None` when it generates no box.
    fn pseudo(&self, node: NodeId, after: bool) -> Option<(StyleId, std::sync::Arc<str>)> {
        let _ = (node, after);
        None
    }
}

#[cfg(test)]
mod text_transform_tests {
    use super::TextTransform;

    #[test]
    fn keeps_utf8_length() {
        assert_eq!(TextTransform::Uppercase.apply('a', false), 'A');
        assert_eq!(TextTransform::Lowercase.apply('Q', true), 'q');
        assert_eq!(TextTransform::Capitalize.apply('w', false), 'W');
        assert_eq!(TextTransform::Capitalize.apply('w', true), 'w');
        // ß uppercases to "SS": left alone.
        assert_eq!(TextTransform::Uppercase.apply('ß', false), 'ß');
        // ı (2 bytes) uppercases to I (1 byte): left alone.
        assert_eq!(TextTransform::Uppercase.apply('ı', false), 'ı');
    }
}
