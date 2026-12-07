//! CSS Syntax, selectors, cascade and computed style (phase-2 design §4).
//!
//! # Pipeline
//!
//! 1. [`parse_stylesheet`] turns CSS text into a [`Stylesheet`]: flat, index-based records
//!    (selectors, expanded declarations, `@media` conditions) plus a rule index by id, class
//!    and tag. The user-agent sheet is compiled ahead of time by `cargo xtask gen css-ua`
//!    ([`ua_stylesheet`]); nothing is parsed at start-up.
//! 2. [`StyleEngine::style_document`] walks the DOM iteratively, matches selectors, runs the
//!    cascade (origin and `!important`, specificity, order, `style=""`), resolves `var()`
//!    and computes values. Equal computed styles are interned into shared groups
//!    ([`Styles::group_count`]).
//!
//! # Notes for layout
//!
//! - Lengths are 1/64 px fixed point ([`PX`]); `Length::Percent` is in 1/64 %. Resolve
//!   percentages with [`Length::resolve`].
//! - `max-width`/`max-height` of [`Length::Auto`] mean `none`; `min-*` of `Auto` mean `0`.
//! - Border widths are used values: 0 when the style is `none`/`hidden`, otherwise snapped to
//!   whole device px (at least 1 px).
//! - `display` is already blockified for floats, absolutely positioned boxes and the root;
//!   `float` is `none` for absolutely positioned boxes. Unsupported display types map to
//!   `Block` (`flex`, `grid`, `table-*`) or `InlineBlock` (`inline-flex`, …).
//! - Text nodes map to their parent element's style ([`Styles::get`] on a text node id).
//! - Anonymous boxes: use [`ComputedStyle::anonymous_child`].
//! - `line-height: <number>` is kept as a number ([`LineHeight::Number`], 1/1024 units) and
//!   resolved per element with [`ComputedStyle::line_height_px`].
//!
//! # Robustness
//!
//! No input makes the crate panic or recurse in proportion to its size: the component-value
//! tree is a flat vector, selector nesting, `var()` depth and result size are capped by
//! [`CssLimits`], and the document walk uses an explicit stack.

#[rustfmt::skip]
mod generated;

mod cascade;
pub mod color;
mod computed;
mod media;
mod props;
mod selector;
mod sheet;
mod stylesheet;
pub mod syntax;
mod values;
mod var;

#[cfg(test)]
mod ua_drift;

pub use cascade::{StyleEngine, StyleId, Styles, Viewport};
pub use computed::{
    BorderStyle, BoxSizing, Clear, ComputedStyle, Display, Float, FontFamily, FontStyle, LineBreak,
    LineHeight, ListStyleType, MEDIUM_BORDER, MEDIUM_FONT_SIZE, Overflow, OverflowWrap, Position,
    Sides, TextAlign, TextDecorationLine, Visibility, WhiteSpace, WordBreak,
};
pub use selector::{ElementState, dynamic};
pub use sheet::CompiledSheet;
pub use stylesheet::{
    CssError, CssErrorKind, CssLimits, Origin, Stylesheet, parse_stylesheet, stylesheet_parse_count,
};
pub use values::{Length, PX, Rgba};

/// The user-agent stylesheet, compiled from `data/ua.css` at build time (static data; this
/// never parses or allocates).
pub fn ua_stylesheet() -> &'static CompiledSheet {
    &generated::UA_SHEET
}
