//! Bitmaps the rasterizer draws for `Item::Image` (phase-3 design §7).
//!
//! The rasterizer never decodes: the page's image store (WP-IM, `patina-render/src/images.rs`)
//! implements [`ImageSource`] and hands over decoded pixels by the `image` id the display list
//! carries.

/// Decoded pixels of one image: RGBA8, premultiplied alpha, rows top to bottom, no padding.
/// A bitmap whose `rgba.len()` is not `width * height * 4` is not drawn.
#[derive(Clone, Copy, Debug)]
pub struct ImagePixels<'a> {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// `width * height * 4` bytes.
    pub rgba: &'a [u8],
}

/// Gives the rasterizer the pixels of an `Item::Image { image, .. }`.
pub trait ImageSource {
    /// The bitmap for `image`, or `None` if it is not decoded (nothing is drawn).
    fn image(&self, image: u32) -> Option<ImagePixels<'_>>;
}

/// An [`ImageSource`] with no images.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoImages;

impl ImageSource for NoImages {
    fn image(&self, _image: u32) -> Option<ImagePixels<'_>> {
        None
    }
}
