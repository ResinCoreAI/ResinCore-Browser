//! Computed values of the phase-2 property set (phase-2 design §4).

use std::sync::Arc;

use crate::grid::{GridAreas, GridAutoFlow, GridLine, TrackEntry, TrackSize};
use crate::values::{Length, PX, Rgba};

/// Per-side values in CSS order (top, right, bottom, left).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Sides<T> {
    /// Top.
    pub top: T,
    /// Right.
    pub right: T,
    /// Bottom.
    pub bottom: T,
    /// Left.
    pub left: T,
}

impl<T: Copy> Sides<T> {
    /// The same value on every side.
    pub const fn all(v: T) -> Self {
        Self {
            top: v,
            right: v,
            bottom: v,
            left: v,
        }
    }
}

/// `display`, reduced to the phase-2 set: other values compute to `Block`, except
/// `inline-flex`/`inline-grid`/`inline-table` (→ `InlineBlock`) and `ruby`/`ruby-text`/
/// `ruby-base`/`run-in` (→ `Inline`). Floated, absolutely positioned and root elements are
/// blockified (CSS Display 3 §2.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Display {
    /// `block` (and everything that maps to it).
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
    /// `fixed`.
    Fixed,
    /// `sticky`.
    Sticky,
}

/// `float` (`inline-start`/`inline-end` map to left/right in phase 2, which is LTR only).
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

/// `border-*-style` (phase 2 paints only `Solid`; `None`/`Hidden` give a zero width).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum BorderStyle {
    /// `none`.
    #[default]
    None,
    /// `hidden`.
    Hidden,
    /// `dotted`.
    Dotted,
    /// `dashed`.
    Dashed,
    /// `solid`.
    Solid,
    /// `double`.
    Double,
    /// `groove`.
    Groove,
    /// `ridge`.
    Ridge,
    /// `inset`.
    Inset,
    /// `outset`.
    Outset,
}

/// One entry of `font-family`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum FontFamily {
    /// `serif`.
    Serif,
    /// `sans-serif`.
    SansSerif,
    /// `monospace`.
    Monospace,
    /// `cursive`.
    Cursive,
    /// `fantasy`.
    Fantasy,
    /// `system-ui` (and the `ui-*` generics).
    SystemUi,
    /// Other generics (`math`, `emoji`, `fangsong`): fall back to the default font.
    OtherGeneric,
    /// A named family as written (quotes removed, identifiers joined by one space).
    Named(Box<str>),
}

/// `font-style`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum FontStyle {
    /// `normal`.
    #[default]
    Normal,
    /// `italic`.
    Italic,
    /// `oblique`.
    Oblique,
}

/// Computed `line-height`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum LineHeight {
    /// `normal`: use the font's metrics.
    #[default]
    Normal,
    /// A multiplier of the element's font size, in 1/1024 (`Number(1536)` = 1.5).
    Number(i32),
    /// A length in 1/64 px (percentages and `em` are already resolved).
    Px(i32),
}

impl LineHeight {
    /// Scale of [`LineHeight::Number`]: 1/65536, fine enough that the used line height of a
    /// number like `1.62` truncates to the same 1/64 px as Chrome's (`16px * 1.62` is
    /// 25.90625 px, not 25.921875 px as a 1/1024 number would give).
    pub const NUMBER_SCALE: i32 = 65536;
}

/// `text-align` (`start`/`end` are left/right in phase 2, which is LTR only;
/// `match-parent` computes to the parent's value).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum TextAlign {
    /// `start`.
    #[default]
    Start,
    /// `end`.
    End,
    /// `left`.
    Left,
    /// `right`.
    Right,
    /// `center`.
    Center,
    /// `justify`.
    Justify,
}

/// `text-decoration-line` as bit flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct TextDecorationLine(pub u8);

impl TextDecorationLine {
    /// No decoration.
    pub const NONE: Self = Self(0);
    /// `underline`.
    pub const UNDERLINE: Self = Self(1);
    /// `overline`.
    pub const OVERLINE: Self = Self(2);
    /// `line-through`.
    pub const LINE_THROUGH: Self = Self(4);
    /// `blink` (parsed, never drawn).
    pub const BLINK: Self = Self(8);

    /// `true` if every flag of `other` is set.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0 && other.0 != 0
    }

    /// `true` when no flag is set.
    pub const fn is_none(self) -> bool {
        self.0 == 0
    }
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

/// `text-wrap-style` (CSS Text 4 §6.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum TextWrapStyle {
    /// `auto`: greedy line breaking.
    #[default]
    Auto,
    /// `balance`: lines of about equal length (short blocks only).
    Balance,
    /// `stable`: like `auto` (no reflow on edit to avoid).
    Stable,
    /// `pretty`: avoid a last line of a single short word.
    Pretty,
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
    /// `break-spaces`.
    BreakSpaces,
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
    /// `break-word` (legacy; behaves as `normal` + `overflow-wrap: anywhere`).
    BreakWord,
}

/// `overflow-wrap` (alias `word-wrap`).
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
pub enum LineBreak {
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

/// `list-style-type` (phase 2 draws `Disc`, `Decimal`, `Thai` and `None`; the others are
/// parsed so that layout can fall back).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum ListStyleType {
    /// `disc`.
    #[default]
    Disc,
    /// `circle`.
    Circle,
    /// `square`.
    Square,
    /// `decimal`.
    Decimal,
    /// `decimal-leading-zero`.
    DecimalLeadingZero,
    /// `thai`.
    Thai,
    /// `lower-alpha` / `lower-latin`.
    LowerAlpha,
    /// `upper-alpha` / `upper-latin`.
    UpperAlpha,
    /// `lower-roman`.
    LowerRoman,
    /// `upper-roman`.
    UpperRoman,
    /// `none`.
    None,
}

/// `visibility`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Visibility {
    /// `visible`.
    #[default]
    Visible,
    /// `hidden`.
    Hidden,
    /// `collapse`.
    Collapse,
}

/// `overflow` (one value for both axes; phase 2 clips everything except `Visible`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Overflow {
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

// ------------------------------------------------------------------------------------------
// Phase 3 (phase-3 design §6.1, §8, §9; WP-L0). Every type below is new; the phase-2 fields
// above keep their meaning.

/// The inner (or internal, or box) display type that [`Display`] drops: what kind of
/// formatting context a box establishes for its contents (CSS Display 3 §2).
///
/// [`ComputedStyle::display`] keeps the phase-2 reduction (outer type only), so a
/// `display: flex` element has `display == Block` and `display_inside == Flex`, and
/// `inline-table` has `display == InlineBlock` and `display_inside == Table`.
/// Blockified internal table boxes (floated, absolutely positioned, root, flex/grid items)
/// become `Flow`, as CSS 2.1 §9.7 and CSS Display 3 §2.7 say.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum DisplayInside {
    /// `block`, `inline`, `inline-block`, `list-item`, `none`, `ruby*`, `run-in`.
    #[default]
    Flow,
    /// `flow-root`.
    FlowRoot,
    /// `flex`, `inline-flex`.
    Flex,
    /// `grid`, `inline-grid` (laid out as `Flow` in phase 3).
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
    /// `contents` (`display` is `Block`, as in phase 2).
    Contents,
}

impl DisplayInside {
    /// `true` for the internal table display types (row groups, rows, cells, columns,
    /// column groups, captions).
    pub const fn is_internal_table(self) -> bool {
        matches!(
            self,
            DisplayInside::TableRowGroup
                | DisplayInside::TableHeaderGroup
                | DisplayInside::TableFooterGroup
                | DisplayInside::TableRow
                | DisplayInside::TableCell
                | DisplayInside::TableColumnGroup
                | DisplayInside::TableColumn
                | DisplayInside::TableCaption
        )
    }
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
    /// A length (`Px`, 1/64 px) or a percentage of the element's own `line-height`
    /// (`Percent`, 1/64 %; layout resolves it). Never `Auto`.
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

/// `justify-content` (CSS Box Alignment 3 values that apply to flex containers; `safe` and
/// `unsafe` are not supported, so declarations using them are dropped).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum JustifyContent {
    /// `normal` (behaves as `flex-start` in flex containers).
    #[default]
    Normal,
    /// `flex-start`.
    FlexStart,
    /// `flex-end`.
    FlexEnd,
    /// `center`.
    Center,
    /// `space-between`.
    SpaceBetween,
    /// `space-around`.
    SpaceAround,
    /// `space-evenly`.
    SpaceEvenly,
    /// `stretch` (behaves as `flex-start` in flex containers).
    Stretch,
    /// `start`.
    Start,
    /// `end`.
    End,
    /// `left`.
    Left,
    /// `right`.
    Right,
}

/// `align-items`, and `align-self` other than `auto` (CSS Box Alignment 3; no `safe`/`unsafe`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum AlignItems {
    /// `normal` (behaves as `stretch` for flex items).
    #[default]
    Normal,
    /// `stretch`.
    Stretch,
    /// `flex-start`.
    FlexStart,
    /// `flex-end`.
    FlexEnd,
    /// `center`.
    Center,
    /// `baseline` / `first baseline`.
    Baseline,
    /// `last baseline`.
    LastBaseline,
    /// `start`.
    Start,
    /// `end`.
    End,
    /// `self-start`.
    SelfStart,
    /// `self-end`.
    SelfEnd,
}

/// `align-content` (CSS Box Alignment 3 values that apply to flex containers; no
/// `safe`/`unsafe`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum AlignContent {
    /// `normal` (behaves as `stretch` in flex containers).
    #[default]
    Normal,
    /// `flex-start`.
    FlexStart,
    /// `flex-end`.
    FlexEnd,
    /// `center`.
    Center,
    /// `space-between`.
    SpaceBetween,
    /// `space-around`.
    SpaceAround,
    /// `space-evenly`.
    SpaceEvenly,
    /// `stretch`.
    Stretch,
    /// `start`.
    Start,
    /// `end`.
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

/// `color-scheme` (CSS Color Adjustment 1 §2): the colour schemes an element supports.
/// `normal` supports neither scheme explicitly and is drawn light.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct ColorSchemes {
    /// `light` is listed.
    pub light: bool,
    /// `dark` is listed.
    pub dark: bool,
    /// `only` is given (the UA may not force another scheme).
    pub only: bool,
}

impl ColorSchemes {
    /// The scheme the element is drawn in for the user's preference `pref`: the preferred
    /// scheme when it is supported, else the one supported scheme, else light.
    pub fn used(self, pref: crate::media::ColorScheme) -> crate::media::ColorScheme {
        use crate::media::ColorScheme;
        match (self.light, self.dark) {
            (true, true) => pref,
            (false, true) => ColorScheme::Dark,
            _ => ColorScheme::Light,
        }
    }
}

/// `column-fill` (CSS Multi-column 1 §7.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum ColumnFill {
    /// `balance` (also `balance-all`).
    #[default]
    Balance,
    /// `auto`.
    Auto,
}

/// Largest used `column-count` (larger values are clamped; CSS Multi-column 1 lets UAs
/// limit it).
pub const MAX_COLUMN_COUNT: u32 = 1000;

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

/// `aspect-ratio`.
///
/// The ratio is kept as two positive integers in 1/1024 units (`16 / 9` is
/// `(16384, 9216)`), so equal ratios written differently (`2/1`, `4/2`) compare unequal but
/// give the same used ratio. A degenerate ratio (`0`, or a side that overflows) is `None`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AspectRatio {
    /// `auto` was given (alone or with a ratio): a replaced element uses its natural ratio
    /// when it has one.
    pub auto: bool,
    /// The preferred ratio (width, height), if any.
    pub ratio: Option<(u32, u32)>,
}

impl AspectRatio {
    /// The initial value, `auto`.
    pub const AUTO: AspectRatio = AspectRatio {
        auto: true,
        ratio: None,
    };
    /// Scale of the stored ratio sides.
    pub const SCALE: u32 = 1024;
}

impl Default for AspectRatio {
    fn default() -> Self {
        Self::AUTO
    }
}

/// An intrinsic size keyword used as the value of a sizing property (CSS Sizing 3 §3.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SizeKeyword {
    /// `min-content`.
    MinContent,
    /// `max-content`.
    MaxContent,
    /// `fit-content`.
    FitContent,
}

/// The sizing properties whose computed value is an intrinsic size keyword. The `Length` field
/// of such a property is `Auto`, so code that does not know the keywords sees `auto`
/// (phase 2 behaviour).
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

/// `cursor` (the keyword; `url()` images are skipped, the fallback keyword is kept).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[allow(missing_docs)]
pub enum Cursor {
    #[default]
    Auto,
    Default,
    None,
    ContextMenu,
    Help,
    Pointer,
    Progress,
    Wait,
    Cell,
    Crosshair,
    Text,
    VerticalText,
    Alias,
    Copy,
    Move,
    NoDrop,
    NotAllowed,
    Grab,
    Grabbing,
    AllScroll,
    ColResize,
    RowResize,
    NResize,
    EResize,
    SResize,
    WResize,
    NeResize,
    NwResize,
    SeResize,
    SwResize,
    EwResize,
    NsResize,
    NeswResize,
    NwseResize,
    ZoomIn,
    ZoomOut,
}

/// `pointer-events` (the SVG-only values are not accepted).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum PointerEvents {
    /// `auto`.
    #[default]
    Auto,
    /// `none`: hit testing skips the element (its descendants may still be hit).
    None,
}

/// Scale of the fixed-point numbers in [`ComputedStyle`] (`flex-grow`, `flex-shrink`):
/// `1024` is 1.0.
pub const NUMBER_SCALE: i32 = 1024;

/// Largest stored `flex-grow` / `flex-shrink` (2^24 in [`NUMBER_SCALE`] units, i.e. 16384.0).
/// Multiply factors with sizes in `i64`.
pub const MAX_FLEX_FACTOR: i32 = 1 << 24;

/// Computed values of every property in the phase-2 set.
///
/// All lengths are fixed point (1/64 px) so equal inputs give equal styles on every OS;
/// equal styles are interned into one shared group ([`crate::Styles::group_count`]).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ComputedStyle {
    /// `display` (after blockification).
    pub display: Display,
    /// `position`.
    pub position: Position,
    /// `top`, `right`, `bottom`, `left`.
    pub inset: Sides<Length>,
    /// `float` (`None` when absolutely positioned).
    pub float: Float,
    /// `clear`.
    pub clear: Clear,
    /// `width` (intrinsic keywords compute to `Auto`; see `size_keywords`).
    pub width: Length,
    /// `height`.
    pub height: Length,
    /// `min-width` (`Auto` is the initial value and behaves as 0 for blocks).
    pub min_width: Length,
    /// `min-height`.
    pub min_height: Length,
    /// `max-width` (`Auto` means `none`).
    pub max_width: Length,
    /// `max-height` (`Auto` means `none`).
    pub max_height: Length,
    /// `margin-*`.
    pub margin: Sides<Length>,
    /// `padding-*` (never `Auto`).
    pub padding: Sides<Length>,
    /// Used border widths in 1/64 px: 0 when the style is `none`/`hidden`, otherwise snapped
    /// to whole pixels (at least 1 px for a non-zero width).
    pub border_width: Sides<i32>,
    /// `border-*-style`.
    pub border_style: Sides<BorderStyle>,
    /// `border-*-color` (`currentcolor` resolved).
    pub border_color: Sides<Rgba>,
    /// `box-sizing`.
    pub box_sizing: BoxSizing,
    /// `color`.
    pub color: Rgba,
    /// `background-color` (`currentcolor` resolved).
    pub background_color: Rgba,
    /// `font-family` (shared between styles that inherit it).
    pub font_family: Arc<[FontFamily]>,
    /// `font-size` in 1/64 px.
    pub font_size: i32,
    /// `font-weight`, 1–1000.
    pub font_weight: u16,
    /// `font-style`.
    pub font_style: FontStyle,
    /// `line-height`.
    pub line_height: LineHeight,
    /// `text-align`.
    pub text_align: TextAlign,
    /// `text-indent` (`Px` or `Percent`).
    pub text_indent: Length,
    /// `text-decoration-line` set on this element (not propagated; see the crate docs).
    pub text_decoration_line: TextDecorationLine,
    /// `white-space`.
    pub white_space: WhiteSpace,
    /// `word-break`.
    pub word_break: WordBreak,
    /// `overflow-wrap`.
    pub overflow_wrap: OverflowWrap,
    /// `line-break`.
    pub line_break: LineBreak,
    /// `list-style-type`.
    pub list_style_type: ListStyleType,
    /// `visibility`.
    pub visibility: Visibility,
    /// `overflow` as one value: both axes when [`overflow_x`](Self::overflow_x) and
    /// [`overflow_y`](Self::overflow_y) are equal, `Visible` when they differ (phase-2 layout
    /// reads only this; per-axis layout reads the two phase-3 fields).
    pub overflow: Overflow,

    // ---------------------------------------------------------------- phase 3 (WP-L0)
    /// Inner display type (`flex`, `table`, internal table types, ...); see
    /// [`DisplayInside`]. Not a property of its own: computed from `display`.
    pub display_inside: DisplayInside,
    /// `overflow-x` (after the CSS Overflow 3 fix-up: if one axis is `visible`/`clip` and the
    /// other is not, `visible` becomes `auto` and `clip` becomes `hidden`).
    pub overflow_x: Overflow,
    /// `overflow-y` (same fix-up as `overflow_x`).
    pub overflow_y: Overflow,
    /// `z-index`: `None` is `auto`.
    pub z_index: Option<i32>,
    /// `opacity` as an alpha value: 255 = 1.0, 0 = 0.0. Any value below 1.0 is at most 254,
    /// so `opacity < 255` means "creates a stacking context".
    pub opacity: u8,
    /// `vertical-align`.
    pub vertical_align: VerticalAlign,
    /// `text-decoration-color` (`currentcolor` resolved to this element's `color`).
    pub text_decoration_color: Rgba,
    /// `flex-direction`.
    pub flex_direction: FlexDirection,
    /// `flex-wrap`.
    pub flex_wrap: FlexWrap,
    /// `flex-grow` in [`NUMBER_SCALE`] units (`1024` = 1.0), `0..=MAX_FLEX_FACTOR`.
    pub flex_grow: i32,
    /// `flex-shrink` in [`NUMBER_SCALE`] units, `0..=MAX_FLEX_FACTOR` (initial `1024`).
    pub flex_shrink: i32,
    /// `flex-basis`.
    pub flex_basis: FlexBasis,
    /// `justify-content`.
    pub justify_content: JustifyContent,
    /// `align-items`.
    pub align_items: AlignItems,
    /// `align-self`: `None` is `auto` (use the parent's `align-items`).
    pub align_self: Option<AlignItems>,
    /// `align-content`.
    pub align_content: AlignContent,
    /// `order`.
    pub order: i32,
    /// `row-gap`: `Auto` is `normal` (0 in flex containers), else `Px` or `Percent`.
    pub row_gap: Length,
    /// `column-gap`: `Auto` is `normal` (0 in flex containers), else `Px` or `Percent`.
    pub column_gap: Length,
    /// `border-collapse`.
    pub border_collapse: BorderCollapse,
    /// `border-spacing` (horizontal, vertical) in 1/64 px, never negative.
    pub border_spacing: (i32, i32),
    /// `table-layout`.
    pub table_layout: TableLayout,
    /// `column-count`: `None` is `auto`, else `1..=MAX_COLUMN_COUNT`.
    pub column_count: Option<u32>,
    /// `column-width`: `Auto` or a non-negative `Px`.
    pub column_width: Length,
    /// `column-fill`.
    pub column_fill: ColumnFill,
    /// `color-scheme` (inherited).
    pub color_scheme: ColorSchemes,
    /// `caption-side`.
    pub caption_side: CaptionSide,
    /// `empty-cells`.
    pub empty_cells: EmptyCells,
    /// `aspect-ratio`.
    pub aspect_ratio: AspectRatio,
    /// `cursor`.
    pub cursor: Cursor,
    /// `pointer-events`.
    pub pointer_events: PointerEvents,
    /// Intrinsic size keywords of `width`, `height` and their min/max (the matching
    /// `Length` fields are `Auto`).
    pub size_keywords: SizeKeywords,
    /// An absolutely positioned box whose `display` before blockification was block-level:
    /// its static position is that of a block box (CSS 2.1 §10.3.7), not of an inline one.
    pub static_block_level: bool,

    // ---------------------------------------------------------------- modern CSS (grid)
    /// `grid-template-columns` (empty = `none`), lengths computed.
    pub grid_template_columns: Arc<[TrackEntry]>,
    /// `grid-template-rows` (empty = `none`).
    pub grid_template_rows: Arc<[TrackEntry]>,
    /// `grid-template-areas` (`None` = `none`).
    pub grid_template_areas: Option<Arc<GridAreas>>,
    /// `grid-auto-columns`.
    pub grid_auto_columns: Arc<[TrackSize]>,
    /// `grid-auto-rows`.
    pub grid_auto_rows: Arc<[TrackSize]>,
    /// `grid-auto-flow`.
    pub grid_auto_flow: GridAutoFlow,
    /// `grid-row-start`, `grid-row-end`.
    pub grid_row: (GridLine, GridLine),
    /// `grid-column-start`, `grid-column-end`.
    pub grid_column: (GridLine, GridLine),
    /// `justify-items` (`legacy` is not supported; `left`/`right` compute to `start`/`end`).
    pub justify_items: AlignItems,
    /// `justify-self`: `None` is `auto` (use the parent's `justify-items`).
    pub justify_self: Option<AlignItems>,

    // ---------------------------------------------------------------- modern CSS (decorations)
    /// `background-image` layers, top first (`None` = `none`, an image or an unsupported
    /// gradient), colors computed.
    pub background_image: Arc<[Option<crate::decor::Gradient>]>,
    /// `background-clip` of the final layer, which clips `background-color` too (the layers
    /// keep their own in [`Self::background_image`]).
    pub background_clip: crate::decor::BgBox,
    /// `box-shadow`, first on top.
    pub box_shadow: Arc<[crate::decor::Shadow]>,
    /// `border-*-radius` (top-left, top-right, bottom-right, bottom-left), horizontal and
    /// vertical radius each.
    pub border_radius: [[Length; 2]; 4],
    /// `transform`, `translate`, `rotate` and `scale` (in that order: the used transform is
    /// `translate · rotate · scale · transform`).
    pub transforms: [crate::transform::Transform; 4],
    /// The same four properties as 3D functions, each `Some` when its list has a 3D
    /// function (`rotateY()`, `perspective()`, `translateZ()`...).
    pub transforms_3d: [Option<Arc<[crate::transform::Op3]>>; 4],
    /// `transform-origin`.
    pub transform_origin: crate::transform::Origin,
    /// `perspective` in 1/64 px (`None` = `none`).
    pub perspective: Option<i32>,
    /// `perspective-origin` (z is 0).
    pub perspective_origin: crate::transform::Origin,
    /// `backface-visibility: hidden`.
    pub backface_hidden: bool,
    /// `text-transform` (inherited).
    pub text_transform: TextTransform,
    /// `text-wrap-style` (inherited).
    pub text_wrap_style: TextWrapStyle,
    /// `letter-spacing` in 1/64 px (`normal` = 0; inherited).
    pub letter_spacing: i32,

    // ---------------------------------------------------------------- css-animations
    /// `animation-*` and `transition-*` (css-animations design §2); `None` when every one of
    /// them has its initial value. Not inherited.
    pub motion: Option<Arc<crate::anim::Motion>>,

    // ---------------------------------------------------------------- svg paint
    /// `fill`, `stroke` and the other SVG paint properties (inherited; read only by the
    /// inline SVG renderer).
    pub svg: crate::svgpaint::SvgStyle,

    // ---------------------------------------------------------------- generated content
    /// `content`: `None` for `normal` and `none` (a `::before`/`::after` with it generates no
    /// box), otherwise the content list. Not inherited.
    pub content: Option<Arc<[crate::content::ContentItem]>>,
    /// `counter-reset`, `counter-set` and `counter-increment`; `None` when all are `none`.
    /// Not inherited.
    pub counters: Option<Arc<crate::content::CounterOps>>,
}

/// Initial `font-size` (`medium`) in 1/64 px.
pub const MEDIUM_FONT_SIZE: i32 = 16 * PX;

/// Initial border width (`medium` = 3 px) in 1/64 px, used when the style is not `none`.
pub const MEDIUM_BORDER: i32 = 3 * PX;

impl ComputedStyle {
    /// Initial values of every property (the style of a root element with no rules).
    ///
    /// The initial `font-family` is `sans-serif` (the families phase 2 embeds).
    pub fn initial() -> Self {
        Self::initial_with_family(Arc::from(vec![FontFamily::SansSerif]))
    }

    pub(crate) fn initial_with_family(font_family: Arc<[FontFamily]>) -> Self {
        Self {
            display: Display::Inline,
            position: Position::Static,
            inset: Sides::all(Length::Auto),
            float: Float::None,
            clear: Clear::None,
            width: Length::Auto,
            height: Length::Auto,
            min_width: Length::Auto,
            min_height: Length::Auto,
            max_width: Length::Auto,
            max_height: Length::Auto,
            margin: Sides::all(Length::ZERO),
            padding: Sides::all(Length::ZERO),
            border_width: Sides::all(0),
            border_style: Sides::all(BorderStyle::None),
            border_color: Sides::all(Rgba::BLACK),
            box_sizing: BoxSizing::ContentBox,
            color: Rgba::BLACK,
            background_color: Rgba::TRANSPARENT,
            font_family,
            font_size: MEDIUM_FONT_SIZE,
            font_weight: 400,
            font_style: FontStyle::Normal,
            line_height: LineHeight::Normal,
            text_align: TextAlign::Start,
            text_indent: Length::ZERO,
            text_decoration_line: TextDecorationLine::NONE,
            white_space: WhiteSpace::Normal,
            word_break: WordBreak::Normal,
            overflow_wrap: OverflowWrap::Normal,
            line_break: LineBreak::Auto,
            list_style_type: ListStyleType::Disc,
            visibility: Visibility::Visible,
            overflow: Overflow::Visible,
            display_inside: DisplayInside::Flow,
            overflow_x: Overflow::Visible,
            overflow_y: Overflow::Visible,
            z_index: None,
            opacity: 255,
            vertical_align: VerticalAlign::Baseline,
            text_decoration_color: Rgba::BLACK,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Nowrap,
            flex_grow: 0,
            flex_shrink: NUMBER_SCALE,
            flex_basis: FlexBasis::Auto,
            justify_content: JustifyContent::Normal,
            align_items: AlignItems::Normal,
            align_self: None,
            align_content: AlignContent::Normal,
            order: 0,
            row_gap: Length::Auto,
            column_gap: Length::Auto,
            border_collapse: BorderCollapse::Separate,
            border_spacing: (0, 0),
            table_layout: TableLayout::Auto,
            column_count: None,
            column_width: Length::Auto,
            column_fill: ColumnFill::Balance,
            color_scheme: ColorSchemes {
                light: false,
                dark: false,
                only: false,
            },
            caption_side: CaptionSide::Top,
            empty_cells: EmptyCells::Show,
            aspect_ratio: AspectRatio::AUTO,
            cursor: Cursor::Auto,
            pointer_events: PointerEvents::Auto,
            size_keywords: SizeKeywords::default(),
            static_block_level: false,
            grid_template_columns: crate::grid::no_tracks(),
            grid_template_rows: crate::grid::no_tracks(),
            grid_template_areas: None,
            grid_auto_columns: crate::grid::auto_tracks(),
            grid_auto_rows: crate::grid::auto_tracks(),
            grid_auto_flow: GridAutoFlow::default(),
            grid_row: (GridLine::Auto, GridLine::Auto),
            grid_column: (GridLine::Auto, GridLine::Auto),
            justify_items: AlignItems::Normal,
            justify_self: None,
            background_image: crate::decor::no_images(),
            background_clip: crate::decor::BgBox::Border,
            box_shadow: crate::decor::no_shadows(),
            border_radius: [[Length::Px(0); 2]; 4],
            text_transform: TextTransform::None,
            text_wrap_style: TextWrapStyle::Auto,
            letter_spacing: 0,
            motion: None,
            svg: crate::svgpaint::SvgStyle::default(),
            transforms: [crate::transform::Transform::IDENTITY; 4],
            transforms_3d: [None, None, None, None],
            transform_origin: crate::transform::Origin::CENTER,
            perspective: None,
            perspective_origin: crate::transform::Origin::CENTER,
            backface_hidden: false,
            content: None,
            counters: None,
        }
    }

    /// The style of an anonymous box whose parent has this style (CSS 2.1 §9.2.1.1): the
    /// inherited properties of `self` and initial values for the rest.
    pub fn anonymous_child(&self, display: Display) -> Self {
        let mut s = Self::initial_with_family(self.font_family.clone());
        s.inherit_from(self);
        s.display = display;
        s.text_decoration_color = s.color;
        s
    }

    /// Copy the inherited properties from `parent`.
    pub(crate) fn inherit_from(&mut self, parent: &ComputedStyle) {
        self.color = parent.color;
        self.font_family = parent.font_family.clone();
        self.font_size = parent.font_size;
        self.font_weight = parent.font_weight;
        self.font_style = parent.font_style;
        self.line_height = parent.line_height;
        self.text_align = parent.text_align;
        self.text_indent = parent.text_indent;
        self.white_space = parent.white_space;
        self.text_transform = parent.text_transform;
        self.text_wrap_style = parent.text_wrap_style;
        self.letter_spacing = parent.letter_spacing;
        self.word_break = parent.word_break;
        self.overflow_wrap = parent.overflow_wrap;
        self.line_break = parent.line_break;
        self.list_style_type = parent.list_style_type;
        self.visibility = parent.visibility;
        self.border_collapse = parent.border_collapse;
        self.border_spacing = parent.border_spacing;
        self.caption_side = parent.caption_side;
        self.empty_cells = parent.empty_cells;
        self.cursor = parent.cursor;
        self.pointer_events = parent.pointer_events;
        self.svg = parent.svg.clone();
        self.color_scheme = parent.color_scheme;
    }

    /// Used line height in 1/64 px for a `normal` value of `normal_px`.
    pub fn line_height_px(&self, normal_px: i32) -> i32 {
        match self.line_height {
            LineHeight::Normal => normal_px,
            LineHeight::Px(v) => v,
            LineHeight::Number(n) => {
                // Truncated to 1/64 px like Chrome's LayoutUnit. Half a step of the number is
                // added first so that a number stored a hair below its decimal value (`1.2`)
                // still gives a whole product (`20px * 1.2` = 24 px, not 24 px - 1/64).
                let scale = i64::from(LineHeight::NUMBER_SCALE);
                let fs = i64::from(self.font_size);
                let v = (fs * (2 * i64::from(n) + 1)) / (2 * scale);
                v.clamp(0, crate::values::MAX_LENGTH as i64) as i32
            }
        }
    }
}

impl Default for ComputedStyle {
    fn default() -> Self {
        Self::initial()
    }
}
