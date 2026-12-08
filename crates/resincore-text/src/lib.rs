//! Font parsing, shaping, Thai segmentation and line breaking (phase-2 design §5–§6).
//!
//! The public API is defined in `docs/design/phase-2.md` §5–§6.

pub mod font;
pub mod linebreak;
pub mod segment;
pub mod shape;

pub use font::{
    FaceDescriptor, Family, Font, FontError, FontId, FontLimits, FontMetrics, FontSet,
    GenericFamily, GlyphBox, OutlineBuilder, embedded_thai_font, embedded_ui_font,
};
pub use linebreak::{BreakKind, LineBreakOptions, LineBreakStrictness, WordBreak, line_breaks};
pub use segment::{grapheme_boundaries, thai_clusters, thai_words};
pub use shape::{
    Feature, GlyphRun, Script, ShapeError, ShapeRequest, ShapeStats, ThaiMode, shape,
    shape_with_stats,
};
