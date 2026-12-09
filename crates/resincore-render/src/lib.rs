//! The one HTML to pixels pipeline of phase 2 (design §9, WP-I).
//!
//! `resincore render`, `resincore open`, the reftest harness, the pixels-10 test and
//! `resincore-bench` all draw pages through this crate:
//!
//! ```text
//! HTML ─ resincore-html ─► Document ─ resincore-css ─► Styles
//!      ─ resincore-layout (adapters: CssStyles, TextShaper, TextBreaker) ─► FragmentTree
//!      ─ resincore-paint (LayoutTree) ─► DisplayList ─ resincore-gfx (FontGlyphs) ─► Canvas
//! ```
//!
//! - [`Page`] keeps the document, the computed styles and layout's `LayoutState` (box tree
//!   with all text shaped), so [`Page::relayout`] after a width change reuses shaping, and
//!   [`Page::paint`] / [`Page::paint_region`] draw any part of the page at any scroll offset.
//! - [`render_full`] is the convenience for tests and `render --full`.
//! - [`UiText`] draws the chrome's text with the same shaper and rasterizer.
//!
//! Rules: no `unsafe`, no external crates, no panics on any input, and every input bounded
//! (the limits of each stage, [`MAX_SIDE`] for canvases, [`sheets::MAX_SHEETS`] /
//! [`sheets::MAX_SHEET_BYTES`] for style sheets). Every value that decides a pixel is integer
//! 1/64 px; the font size crosses crate boundaries as `f32` only as `size / 64`, which is
//! exact. Gated output uses only the embedded fonts ([`embedded_fonts`]).
//!
//! Known approximations: bold and italic render with the regular faces (phase 2 embeds only
//! regular ones); `font-family` does not select faces; decoration lines take the text colour;
//! `<img>` is a box (design §1).

mod anim;
pub mod event_loop;
mod fonts;
mod geometry;
pub mod host;
pub mod images;
mod inline_svg;
pub mod interact;
pub mod media;
mod output;
mod page;
mod replaced;
pub mod sheets;
pub mod sysfonts;
mod ui;
pub mod watch;
pub mod webfonts;

pub use fonts::{FontGlyphs, embedded_fonts};
pub use output::{HitResult, PageOutput};
pub use page::{
    CANVAS_BACKGROUND, DARK_CANVAS_BACKGROUND, DEFAULT_VIEWPORT, LoadOptions, MAX_SIDE, Page,
    PageStats, PxRect, Viewport,
};
pub use resincore_css::ColorScheme;
pub use sheets::{NoResources, ResourceLoader};
pub use ui::{MAX_UI_TEXT, UiText};

/// Render `html` at `width` px: the whole page, as tall as its content (at most
/// [`MAX_SIDE`]), laid out with a viewport of `width` × [`DEFAULT_VIEWPORT`]`.height`.
pub fn render_full(html: &str, width: u32) -> resincore_gfx::Canvas {
    let mut page = Page::load(html, Viewport::new(width, DEFAULT_VIEWPORT.height));
    page.render_full()
}
