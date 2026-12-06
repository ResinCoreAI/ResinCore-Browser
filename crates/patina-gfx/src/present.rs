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

use crate::Canvas;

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
    /// Copy `canvas` to the window, composited over opaque white ([`Canvas::copy_to_xrgb`]),
    /// and show it. The surface takes the size of the canvas; an empty canvas (a minimised
    /// window) presents nothing. A canvas whose `pixels` are shorter than `width * height` is
    /// padded with white.
    pub fn present(&mut self, canvas: &Canvas) -> Result<(), PresentError> {
        let (Some(width), Some(height)) = (
            NonZeroU32::new(canvas.width),
            NonZeroU32::new(canvas.height),
        ) else {
            return Ok(());
        };
        self.surface.resize(width, height)?;
        let mut buffer = self.surface.buffer_mut()?;
        let n = canvas.pixels.len().min(buffer.len());
        canvas.copy_to_xrgb(&mut buffer[..n]);
        buffer[n..].fill(0x00FF_FFFF);
        buffer.present()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{Canvas, Rgba};

    /// The window format is `0x00RRGGBB` over white, from the canvas's `0xAARRGGBB`.
    #[test]
    fn window_pixel_format() {
        let mut c = Canvas::new(3, 1).expect("canvas");
        c.pixels = vec![
            crate::premultiply(Rgba::rgb(0x12, 0x34, 0x56)),
            0,
            0x8000_0000,
        ];
        let mut out = [0u32; 3];
        c.copy_to_xrgb(&mut out);
        assert_eq!(out, [0x0012_3456, 0x00FF_FFFF, 0x007F_7F7F]);
    }
}
