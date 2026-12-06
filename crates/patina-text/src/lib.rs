//! Font parsing, shaping, Thai segmentation and line breaking (phase-2 design §5–§6).
//!
//! Phase 2 scaffold (P0): the public API is defined in `docs/design/phase-2.md` and lands with
//! its work package.

pub mod font;
pub mod linebreak;
pub mod segment;
pub mod shape;
