//! 2D vector graphics for ResinCore's SVG and PDF renderers: affine transforms, path
//! segments and flattening ([`geom`]), stroke outlines ([`stroke`]) and a scanline
//! rasterizer into premultiplied RGBA with clip masks and gradient or image sources
//! ([`raster`]).
//!
//! Everything is safe Rust on `f64`; every producer takes a budget (points or work units) so
//! no input can make it take unbounded memory or time.

pub mod geom;
pub mod raster;
pub mod stroke;
