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

/// A part of the window to present, in pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PresentRect {
    /// Left.
    pub x: u32,
    /// Top.
    pub y: u32,
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
}

impl PresentRect {
    /// The part of `self` inside a `width × height` canvas, or `None` if nothing is.
    pub fn clip(self, width: u32, height: u32) -> Option<PresentRect> {
        let x1 = self.x.saturating_add(self.width).min(width);
        let y1 = self.y.saturating_add(self.height).min(height);
        if self.x >= x1 || self.y >= y1 {
            return None;
        }
        Some(PresentRect {
            x: self.x,
            y: self.y,
            width: x1 - self.x,
            height: y1 - self.y,
        })
    }
}

/// `0x00RRGGBB` over opaque white, like [`Canvas::copy_to_xrgb`], for one run of pixels.
fn xrgb(src: &[u32], out: &mut [u32]) {
    for (o, &p) in out.iter_mut().zip(src) {
        let (a, r, g, b) = crate::unpack(p);
        let inv = 255 - a.min(255);
        *o = crate::pack(
            0,
            (r + inv).min(255),
            (g + inv).min(255),
            (b + inv).min(255),
        );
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

    /// Present only the parts of `canvas` inside `damage` (clipped to the canvas): where the
    /// backend gives back the buffer of the last present (buffer age 1), only those rows are
    /// copied and the window is told only those rectangles changed; otherwise (a new or
    /// resized buffer, backends without buffer reuse) the whole canvas is presented as by
    /// [`Presenter::present`]. With no rectangle inside the canvas nothing is presented.
    pub fn present_damage(
        &mut self,
        canvas: &Canvas,
        damage: &[PresentRect],
    ) -> Result<(), PresentError> {
        let (Some(width), Some(height)) = (
            NonZeroU32::new(canvas.width),
            NonZeroU32::new(canvas.height),
        ) else {
            return Ok(());
        };
        let rects: Vec<PresentRect> = damage
            .iter()
            .filter_map(|r| r.clip(canvas.width, canvas.height))
            .collect();
        if rects.is_empty() {
            return Ok(());
        }
        self.surface.resize(width, height)?;
        let mut buffer = self.surface.buffer_mut()?;
        let size = canvas.width as usize * canvas.height as usize;
        if buffer.age() != 1 || buffer.len() != size || canvas.pixels.len() < size {
            let n = canvas.pixels.len().min(buffer.len());
            canvas.copy_to_xrgb(&mut buffer[..n]);
            buffer[n..].fill(0x00FF_FFFF);
            buffer.present()?;
            return Ok(());
        }
        let stride = canvas.width as usize;
        let mut sb = Vec::with_capacity(rects.len());
        for r in &rects {
            for row in r.y..r.y + r.height {
                let start = row as usize * stride + r.x as usize;
                let end = start + r.width as usize;
                if let (Some(src), Some(dst)) =
                    (canvas.pixels.get(start..end), buffer.get_mut(start..end))
                {
                    xrgb(src, dst);
                }
            }
            if let (Some(w), Some(h)) = (NonZeroU32::new(r.width), NonZeroU32::new(r.height)) {
                sb.push(softbuffer::Rect {
                    x: r.x,
                    y: r.y,
                    width: w,
                    height: h,
                });
            }
        }
        buffer.present_with_damage(&sb)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{Canvas, Rgba};

    /// Damage rectangles are clipped to the canvas; nothing outside is presented.
    #[test]
    fn damage_clipping() {
        let r = |x, y, width, height| super::PresentRect {
            x,
            y,
            width,
            height,
        };
        assert_eq!(r(10, 20, 30, 40).clip(100, 100), Some(r(10, 20, 30, 40)));
        assert_eq!(r(90, 95, 30, 40).clip(100, 100), Some(r(90, 95, 10, 5)));
        assert_eq!(r(100, 0, 5, 5).clip(100, 100), None);
        assert_eq!(r(0, 0, 0, 5).clip(100, 100), None);
        assert_eq!(
            r(u32::MAX, u32::MAX, u32::MAX, 1).clip(100, 100),
            None,
            "no overflow"
        );
        assert_eq!(r(5, 5, u32::MAX, u32::MAX).clip(8, 9), Some(r(5, 5, 3, 4)));
    }

    /// A run of pixels converts like the whole canvas does.
    #[test]
    fn row_conversion_matches_canvas() {
        let mut c = Canvas::new(4, 1).expect("canvas");
        c.pixels = vec![
            crate::premultiply(Rgba::rgb(0x12, 0x34, 0x56)),
            0,
            0x8000_0000,
            0xFF00_FF00,
        ];
        let mut whole = [0u32; 4];
        c.copy_to_xrgb(&mut whole);
        let mut row = [0u32; 4];
        super::xrgb(&c.pixels, &mut row);
        assert_eq!(row, whole);
    }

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
