//! Font parsing, shaping, Thai segmentation and line breaking (phase-2 design §5–§6).
//!
//! Phase 2 scaffold (P0): the public API is defined in `docs/design/phase-2.md` and lands with
//! its work package.

pub mod font;
pub mod linebreak;
pub mod segment;
pub mod shape;

pub use font::{
    Font, FontError, FontId, FontLimits, FontMetrics, FontSet, GlyphBox, OutlineBuilder,
    embedded_thai_font, embedded_ui_font,
};
pub use shape::{
    Feature, GlyphRun, Script, ShapeError, ShapeRequest, ShapeStats, ThaiMode, shape,
    shape_with_stats,
};
