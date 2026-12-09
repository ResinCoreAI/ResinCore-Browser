//! CPU rasterizer (phase-2 design §8.2).
//!
//! - [`Canvas`]: premultiplied RGBA, 8 bits per channel, packed `0xAARRGGBB`.
//! - [`Rasterizer::raster`] / [`raster`]: draws a `resincore_paint::DisplayList` with an integer
//!   coverage-accumulation filler (nonzero rule, grayscale anti-aliasing), exact analytic rect
//!   coverage, solid borders, a pixel-snapped clip stack, and glyphs from outlines
//!   ([`GlyphSource`] / [`OutlineSink`]) with 1/4 px horizontal subpixel positioning, no
//!   hinting, and a glyph cache of at most 8 MiB.
//! - [`fill_path`]: fills a [`Path`] directly (chrome icons, tests).
//! - [`encode_png`]: PNG with stored deflate blocks.
//!
//! Every computation that decides a pixel is integer arithmetic (the only float in the
//! interface, `size_px`, is rounded once to 1/64 px), so output is bit-identical on every OS
//! and CPU (phase-2 design §3 rule 4). There is no `unsafe` code. Nothing panics on any input,
//! and memory is bounded by the canvas and the documented limits, never by coordinates.
//!
//! Present (`softbuffer`) lives in the `present` module owned by the window work package; see
//! [`Canvas::copy_to_xrgb`] for the pixel conversion it needs.

mod canvas;
mod coverage;
mod decor;
mod glyph;
mod image;
mod path;
mod png;
pub mod present;
mod raster;
mod warp;

pub use canvas::{Canvas, CanvasError, MAX_CANVAS_SIDE, pack, premultiply, unpack};
pub use glyph::{
    GlyphSource, MAX_GLYPH_CACHE_BYTES, NoGlyphs, OutlineSink, SUBPIXEL_STEPS, Synthesis,
    embolden_strength,
};
pub use image::{ImagePixels, ImageSource, NoImages};
pub use path::{Path, fill_path};
pub use png::{crc32, encode_png};
pub use raster::{
    MAX_CLIP_DEPTH, MAX_LAYER_BYTES, MAX_LAYERS, MAX_RASTER_ITEMS, Rasterizer, raster,
};

pub use resincore_paint::{
    DisplayList, FontId, GlyphInstance, GradientPaint, Item, Rect, Rgba, Warp,
};
