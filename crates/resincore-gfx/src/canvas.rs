//! The pixel target and integer source-over blending.

use core::fmt;

use resincore_paint::Rgba;

/// Largest canvas side in pixels (phase-2 design §13).
pub const MAX_CANVAS_SIDE: u32 = 16384;

/// An RGBA image with premultiplied alpha, 8 bits per channel (phase-2 design §8.2).
///
/// **Pixel packing** (defined by shifts, independent of memory byte order):
/// `pixel = a << 24 | r << 16 | g << 8 | b`, i.e. `0xAARRGGBB`, with `r, g, b <= a`.
/// Rows are stored top to bottom, `width` pixels each, with no padding.
///
/// The fields are public as §8.2 specifies. Drawing functions accept a canvas whose `pixels`
/// is shorter or longer than `width * height` and only touch whole rows that exist, at most
/// [`MAX_CANVAS_SIDE`] in each direction.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Canvas {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// `width * height` packed pixels, see the type docs.
    pub pixels: Vec<u32>,
}

/// Why [`Canvas::new`] failed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CanvasError {
    /// A side is larger than [`MAX_CANVAS_SIDE`].
    TooLarge,
}

impl fmt::Display for CanvasError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => write!(f, "canvas side above {MAX_CANVAS_SIDE} px"),
        }
    }
}

impl std::error::Error for CanvasError {}

/// Packs premultiplied channels into a pixel.
#[inline]
pub const fn pack(a: u32, r: u32, g: u32, b: u32) -> u32 {
    (a << 24) | (r << 16) | (g << 8) | b
}

/// Unpacks a pixel into premultiplied `(a, r, g, b)`.
#[inline]
pub const fn unpack(p: u32) -> (u32, u32, u32, u32) {
    (p >> 24, (p >> 16) & 0xFF, (p >> 8) & 0xFF, p & 0xFF)
}

/// `round(x / 255)` for `x` in `0..=255 * 255`, exact, integer only.
#[inline]
pub(crate) const fn div255(x: u32) -> u32 {
    let t = x + 128;
    (t + (t >> 8)) >> 8
}

/// `round(a * b / 255)` for 8-bit `a`, `b`.
#[inline]
pub(crate) const fn mul255(a: u32, b: u32) -> u32 {
    div255(a * b)
}

/// The premultiplied pixel for a straight-alpha colour.
#[inline]
pub const fn premultiply(c: Rgba) -> u32 {
    let a = c.a as u32;
    pack(
        a,
        mul255(c.r as u32, a),
        mul255(c.g as u32, a),
        mul255(c.b as u32, a),
    )
}

/// Source-over of premultiplied `src` scaled by coverage `cov` (0..=255) onto `dst`.
///
/// `src` channels are scaled by `cov` with [`mul255`], then `dst` is scaled by
/// `255 - src_alpha`. With `cov == 255` and an opaque `src` this returns `src` exactly, so the
/// opaque fast paths elsewhere are bit-identical to this function.
#[inline]
pub(crate) fn blend(dst: u32, src: u32, cov: u32) -> u32 {
    let (sa, sr, sg, sb) = unpack(src);
    let (sa, sr, sg, sb) = if cov >= 255 {
        (sa, sr, sg, sb)
    } else {
        (
            mul255(sa, cov),
            mul255(sr, cov),
            mul255(sg, cov),
            mul255(sb, cov),
        )
    };
    if sa == 255 {
        return pack(sa, sr, sg, sb);
    }
    if sa == 0 && sr == 0 && sg == 0 && sb == 0 {
        return dst;
    }
    let inv = 255 - sa;
    let (da, dr, dg, db) = unpack(dst);
    pack(
        (sa + mul255(da, inv)).min(255),
        (sr + mul255(dr, inv)).min(255),
        (sg + mul255(dg, inv)).min(255),
        (sb + mul255(db, inv)).min(255),
    )
}

/// The region of a canvas that drawing may touch: `(width, rows)`.
pub(crate) fn usable(c: &Canvas) -> (usize, usize) {
    let w = c.width.min(MAX_CANVAS_SIDE) as usize;
    let stride = c.width as usize;
    if w == 0 || stride == 0 {
        return (0, 0);
    }
    let rows = (c.height.min(MAX_CANVAS_SIDE) as usize).min(c.pixels.len() / stride);
    (w, rows)
}

impl Canvas {
    /// A transparent canvas. Fails if a side exceeds [`MAX_CANVAS_SIDE`].
    pub fn new(width: u32, height: u32) -> Result<Canvas, CanvasError> {
        if width > MAX_CANVAS_SIDE || height > MAX_CANVAS_SIDE {
            return Err(CanvasError::TooLarge);
        }
        Ok(Canvas {
            width,
            height,
            pixels: vec![0; width as usize * height as usize],
        })
    }

    /// The pixel at `(x, y)`, if it exists.
    pub fn pixel(&self, x: u32, y: u32) -> Option<u32> {
        if x >= self.width {
            return None;
        }
        let i = (y as usize).checked_mul(self.width as usize)? + x as usize;
        self.pixels.get(i).copied()
    }

    /// Overwrites every pixel with `color` (no blending).
    pub fn fill(&mut self, color: Rgba) {
        let p = premultiply(color);
        self.pixels.iter_mut().for_each(|px| *px = p);
    }

    /// Overwrites the pixels of a rectangle (whole pixels, clipped to the canvas) with
    /// `color`, without blending. Used to clear a strip before repainting it.
    pub fn fill_rect_px(&mut self, x: i32, y: i32, width: i32, height: i32, color: Rgba) {
        let (w, rows) = usable(self);
        let stride = self.width as usize;
        let x0 = (x as i64).clamp(0, w as i64) as usize;
        let x1 = (x as i64 + width as i64).clamp(0, w as i64) as usize;
        let y0 = (y as i64).clamp(0, rows as i64) as usize;
        let y1 = (y as i64 + height as i64).clamp(0, rows as i64) as usize;
        if x0 >= x1 {
            return;
        }
        let p = premultiply(color);
        for row in y0..y1 {
            if let Some(s) = self.pixels.get_mut(row * stride + x0..row * stride + x1) {
                s.iter_mut().for_each(|px| *px = p);
            }
        }
    }

    /// Moves the image up by `dy` rows (down when negative) for scrolling. Rows that scroll in
    /// keep their old contents; repaint them with a raster whose viewport is the exposed strip.
    pub fn scroll_rows(&mut self, dy: i32) {
        let (_, rows) = usable(self);
        let stride = self.width as usize;
        let n = dy.unsigned_abs() as usize;
        if n == 0 || n >= rows || stride == 0 {
            return;
        }
        let len = rows * stride;
        let Some(region) = self.pixels.get_mut(..len) else {
            return;
        };
        if dy > 0 {
            region.copy_within(n * stride.., 0);
        } else {
            region.copy_within(..len - n * stride, n * stride);
        }
    }

    /// Straight-alpha RGBA bytes, row by row (`width * height * 4` bytes; missing pixels are
    /// transparent). Un-premultiplies with integer rounding: `c = round(c * 255 / a)`.
    ///
    /// Sides above [`MAX_CANVAS_SIDE`] are cut to it (like [`crate::encode_png`]).
    pub fn to_rgba8(&self) -> Vec<u8> {
        let w = self.width.min(MAX_CANVAS_SIDE) as usize;
        let h = self.height.min(MAX_CANVAS_SIDE) as usize;
        let stride = self.width as usize;
        let mut out = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                let p = y
                    .checked_mul(stride)
                    .and_then(|i| self.pixels.get(i + x))
                    .copied()
                    .unwrap_or(0);
                let (a, r, g, b) = unpack(p);
                out.extend_from_slice(&[unpremul(r, a), unpremul(g, a), unpremul(b, a), a as u8]);
            }
        }
        out
    }

    /// Writes the canvas composited over opaque white as `0x00RRGGBB` pixels (the format of
    /// common software present APIs). Copies `min(out.len(), pixels.len())` pixels.
    pub fn copy_to_xrgb(&self, out: &mut [u32]) {
        for (o, &p) in out.iter_mut().zip(self.pixels.iter()) {
            let (a, r, g, b) = unpack(p);
            let inv = 255 - a.min(255);
            *o = pack(
                0,
                (r + inv).min(255),
                (g + inv).min(255),
                (b + inv).min(255),
            );
        }
    }
}

/// Straight channel from premultiplied `c` and alpha `a`, rounded, clamped to 255.
#[inline]
pub(crate) fn unpremul(c: u32, a: u32) -> u8 {
    if a == 0 {
        0
    } else if a == 255 {
        c.min(255) as u8
    } else {
        ((c * 255 + a / 2) / a).min(255) as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn div255_is_exact_rounding() {
        for x in 0..=255u32 * 255 {
            let want = (x as f64 / 255.0).round() as u32;
            // Ties (x = 255k + 127.5) never occur for integers.
            assert_eq!(div255(x), want, "x = {x}");
        }
    }

    #[test]
    fn opaque_full_coverage_replaces() {
        let src = premultiply(Rgba::rgb(10, 20, 30));
        assert_eq!(blend(0x8040_2010, src, 255), src);
        assert_eq!(blend(0, premultiply(Rgba::TRANSPARENT), 255), 0);
    }

    #[test]
    fn blend_never_exceeds_alpha() {
        for &d in &[0u32, 0xFFFF_FFFF, 0x80FF_FFFF, 0x7F7F_7F7F] {
            for a in [0u8, 1, 127, 128, 254, 255] {
                for cov in [0u32, 1, 128, 254, 255] {
                    let s = premultiply(Rgba::new(255, 128, 0, a));
                    let (oa, or, og, ob) = unpack(blend(d, s, cov));
                    assert!(oa <= 255 && or <= 255 && og <= 255 && ob <= 255);
                }
            }
        }
    }

    #[test]
    fn scroll_moves_rows() {
        let mut c = Canvas::new(2, 3).unwrap();
        c.pixels = vec![1, 1, 2, 2, 3, 3];
        c.scroll_rows(1);
        assert_eq!(c.pixels, vec![2, 2, 3, 3, 3, 3]);
        c.scroll_rows(-2);
        assert_eq!(c.pixels, vec![2, 2, 3, 3, 2, 2]);
    }
}
