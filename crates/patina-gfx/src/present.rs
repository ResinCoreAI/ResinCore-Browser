//! Software present: put a [`Canvas`] on a window (ADR 0016, phase-2 design §8.2).
//!
//! `softbuffer` lives behind [`Presenter`] so that nothing else in the workspace names it and
//! the rasterizer never knows about windows. The window comes in through the
//! `raw-window-handle` traits, so this module does not depend on `winit` either; the shell
//! passes an `Arc<winit::window::Window>`.
//!
//! No `unsafe` here: `softbuffer`'s API is safe.

use std::fmt;
use std::num::NonZeroU32;

use raw_window_handle::{HasDisplayHandle, HasWindowHandle};

/// A CPU image: `width × height` pixels, row-major from the top-left corner, premultiplied
/// RGBA with 8 bits per channel packed as `0xRRGGBBAA` (red in the most significant byte).
///
/// TEMPORARY (WP-W): the field layout is the one of phase-2 design §8.2. WP-G owns the real
/// `patina_gfx::Canvas`; when it lands, delete this definition, `use crate::Canvas;` here and
/// keep the channel order of [`to_window_pixel`] in step with WP-G's.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Canvas {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// `width * height` pixels, `0xRRGGBBAA`, premultiplied alpha.
    pub pixels: Vec<u32>,
}

/// Why a [`Presenter`] could not be created or could not present.
#[derive(Debug)]
pub struct PresentError(String);

impl fmt::Display for PresentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PresentError {}

impl From<softbuffer::SoftBufferError> for PresentError {
    fn from(e: softbuffer::SoftBufferError) -> Self {
        PresentError(e.to_string())
    }
}

/// Presents canvases on one window.
pub struct Presenter<W: HasDisplayHandle + HasWindowHandle> {
    surface: softbuffer::Surface<W, W>,
    // The surface keeps what it needs of the context; kept anyway so that the display
    // connection outlives the surface on every backend.
    _context: softbuffer::Context<W>,
}

impl<W: HasDisplayHandle + HasWindowHandle + Clone> Presenter<W> {
    /// Connect to the display of `window` and create a surface for it.
    pub fn new(window: W) -> Result<Self, PresentError> {
        let context = softbuffer::Context::new(window.clone())?;
        let surface = softbuffer::Surface::new(&context, window)?;
        Ok(Presenter {
            surface,
            _context: context,
        })
    }
}

impl<W: HasDisplayHandle + HasWindowHandle> Presenter<W> {
    /// Copy `canvas` to the window, composited over opaque white, and show it. The surface
    /// takes the size of the canvas; an empty canvas (a minimised window) presents nothing.
    /// A canvas whose `pixels` are shorter than `width * height` is padded with white.
    pub fn present(&mut self, canvas: &Canvas) -> Result<(), PresentError> {
        let (Some(width), Some(height)) = (
            NonZeroU32::new(canvas.width),
            NonZeroU32::new(canvas.height),
        ) else {
            return Ok(());
        };
        self.surface.resize(width, height)?;
        let mut buffer = self.surface.buffer_mut()?;
        let mut src = canvas.pixels.iter();
        for dst in buffer.iter_mut() {
            *dst = src.next().map_or(0x00FF_FFFF, |&p| to_window_pixel(p));
        }
        buffer.present()?;
        Ok(())
    }
}

/// One canvas pixel (`0xRRGGBBAA`, premultiplied) as a window pixel (`0x00RRGGBB`, the
/// `softbuffer` format), composited over opaque white.
#[inline]
pub fn to_window_pixel(p: u32) -> u32 {
    let [r, g, b, a] = p.to_be_bytes();
    // Premultiplied "source over" on white: c + (255 - a). Saturating, so a pixel that is
    // not validly premultiplied (c > a) cannot wrap.
    let white = 255 - a;
    let [r, g, b] = [r, g, b].map(|c| u32::from(c.saturating_add(white)));
    (r << 16) | (g << 8) | b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_pixel_format() {
        assert_eq!(to_window_pixel(0x1234_56FF), 0x0012_3456);
        // Transparent is white; half-transparent black is mid grey.
        assert_eq!(to_window_pixel(0x0000_0000), 0x00FF_FFFF);
        assert_eq!(to_window_pixel(0x0000_0080), 0x007F_7F7F);
        // Not validly premultiplied: saturates instead of wrapping.
        assert_eq!(to_window_pixel(0xFFFF_FF00), 0x00FF_FFFF);
    }
}
