//! Fragment tree to flat display list (phase-2 design §8.1).
//!
//! - [`build_display_list`] walks a fragment tree (through the [`FragmentSource`] and
//!   [`StyleSource`] traits) iteratively and emits a [`DisplayList`]: background fills, solid
//!   borders, glyph runs, decoration lines and balanced clip push/pop pairs.
//! - [`DisplayList::validate`] checks a list from an untrusted source (clip balance and depth,
//!   glyph ranges, sizes, counts); [`DisplayList::encode`] / [`DisplayList::decode`] give it a
//!   flat byte form.
//! - [`LayoutTree`] presents a `resincore_layout::FragmentTree` through those traits (the real
//!   pipeline); [`fixture`] builds fragment trees by hand for tests.
//!
//! All coordinates are 1/64 px fixed point. Nothing here panics on any input, recurses over
//! input depth, or grows without a limit ([`PaintLimits`]).

mod build;
mod decor;
pub mod fixture;
mod fragment;
mod layout;
mod list;
mod types;

pub use build::{
    CanvasBackground, MAX_FRAGMENTS, PaintParams, build_display_list, build_display_list_params,
    build_display_list_with,
};
pub use fragment::{
    BoxStyle, Decoration, DecorationMetrics, FragmentKindView, FragmentSource, FragmentView,
    ImageKeys, LayerView, NO_FRAGMENT, NoImageKeys, PaintView, StickyView, StyleSource, TextView,
};
pub use layout::{FRAGMENT_STYLE, LayoutTree};
pub use list::{
    DecodeError, DisplayList, GlyphInstance, GradientPaint, Item, MAX_GLYPH_SIZE_PX,
    MAX_GRADIENT_STOPS, PaintLimits, ValidateError, Warp,
};
pub use types::{FontId, Point, Rect, Rgba, StyleId, UNITS_PER_PX};
