//! Bitmaps the rasterizer draws for `Item::Image` (phase-3 design §7).
//!
//! The rasterizer never decodes: the page's image store (WP-IM, `resincore-render/src/images.rs`)
//! implements [`ImageSource`] and hands over decoded pixels by the `image` id the display list
//! carries.
//!
//! Drawing ([`draw_image`]) scales the bitmap into the destination rectangle with integer
//! arithmetic only, so the pixels are the same on every OS and CPU:
//!
//! - The pixels drawn are those of the destination rounded to whole pixels (as clips are),
//!   intersected with the current clip. Every pixel is computed from its absolute position
//!   relative to `dest`, never from the clipped origin, so repainting strip by strip gives the
//!   same pixels as one full repaint.
//! - **Nearest** when the destination is pixel-aligned and exactly the bitmap's size (a copy),
//!   **bilinear** otherwise: the sample point of pixel `x` is
//!   `(x + ½ − dest.x) · bitmap_width / dest.width − ½` source pixels in 24.8 fixed point,
//!   clamped at the edges; the four premultiplied neighbours are weighted in 1/256 steps and
//!   rounded half up. Bilinear of premultiplied pixels stays premultiplied.
//! - Each result is composited source-over.

use resincore_paint::Rect;

use crate::canvas::{Canvas, blend, pack};
use crate::coverage::IRect;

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

/// Fractional bits of the sample position.
const FRAC: i64 = 8;
const ONE: i64 = 1 << FRAC;

/// Integer pixel columns (or rows) `[lo, hi)` of a destination edge pair in 1/64 px,
/// rounded to the nearest pixel like the rasterizer's clips.
fn round_px(v: i64) -> i64 {
    // Nearest, ties up: floor((v + 32) / 64).
    (v + 32).div_euclid(64)
}

/// One axis of the mapping from destination pixels to source samples.
#[derive(Clone, Copy)]
struct Axis {
    /// Destination start, 1/64 px.
    start: i64,
    /// Destination length, 1/64 px (> 0).
    len: i64,
    /// Source pixels on this axis (> 0).
    src: i64,
}

impl Axis {
    /// Nearest source index for destination pixel `p`.
    fn nearest(&self, p: i64) -> usize {
        // i128: `u · src` cannot overflow for any `i32` geometry and bitmap size.
        let u = i128::from(p * 64 + 32 - self.start);
        let s = (u * i128::from(self.src)).div_euclid(i128::from(self.len));
        s.clamp(0, i128::from(self.src - 1)) as usize
    }

    /// `(i0, i1, frac)`: the two source indices and the weight (0..256) of `i1` for
    /// destination pixel `p`.
    fn linear(&self, p: i64) -> (usize, usize, u32) {
        let u = i128::from(p * 64 + 32 - self.start);
        let s = (u * i128::from(self.src) * i128::from(ONE)).div_euclid(i128::from(self.len))
            - i128::from(ONE / 2);
        let i = s >> FRAC;
        let f = (s & i128::from(ONE - 1)) as u32;
        let max = i128::from(self.src - 1);
        (i.clamp(0, max) as usize, (i + 1).clamp(0, max) as usize, f)
    }
}

/// Draws `img` scaled into `dest` (1/64 px) inside `clip` (whole pixels, already within the
/// canvas). Invalid bitmaps and empty rectangles draw nothing; never panics.
pub(crate) fn draw_image(target: &mut Canvas, img: &ImagePixels<'_>, dest: &Rect, clip: IRect) {
    let (bw, bh) = (img.width as usize, img.height as usize);
    if dest.is_empty()
        || bw == 0
        || bh == 0
        || bw.checked_mul(bh).and_then(|n| n.checked_mul(4)) != Some(img.rgba.len())
    {
        return;
    }
    let (x0, y0) = (round_px(i64::from(dest.x)), round_px(i64::from(dest.y)));
    let (x1, y1) = (round_px(dest.right()), round_px(dest.bottom()));
    let r = IRect {
        x0: x0.max(i64::from(clip.x0)) as i32,
        y0: y0.max(i64::from(clip.y0)) as i32,
        x1: x1.min(i64::from(clip.x1)) as i32,
        y1: y1.min(i64::from(clip.y1)) as i32,
    };
    if r.is_empty() {
        return;
    }
    let ax = Axis {
        start: i64::from(dest.x),
        len: i64::from(dest.width),
        src: bw as i64,
    };
    let ay = Axis {
        start: i64::from(dest.y),
        len: i64::from(dest.height),
        src: bh as i64,
    };
    let px = |x: usize, y: usize| -> [u32; 4] {
        let i = (y * bw + x) * 4;
        match img.rgba.get(i..i + 4) {
            Some(p) => [
                u32::from(p[0]),
                u32::from(p[1]),
                u32::from(p[2]),
                u32::from(p[3]),
            ],
            None => [0; 4],
        }
    };
    let stride = target.width as usize;
    let cols = (r.x1 - r.x0) as usize;
    let exact = dest.x % 64 == 0
        && dest.y % 64 == 0
        && i64::from(dest.width) == bw as i64 * 64
        && i64::from(dest.height) == bh as i64 * 64;
    if exact {
        let xs: Vec<usize> = (r.x0..r.x1).map(|x| ax.nearest(i64::from(x))).collect();
        for y in r.y0..r.y1 {
            let sy = ay.nearest(i64::from(y));
            let start = y as usize * stride + r.x0 as usize;
            let Some(dst) = target.pixels.get_mut(start..start + cols) else {
                continue;
            };
            for (d, &sx) in dst.iter_mut().zip(&xs) {
                let [cr, cg, cb, ca] = px(sx, sy);
                if ca != 0 {
                    *d = blend(*d, pack(ca, cr, cg, cb), 255);
                }
            }
        }
        return;
    }
    let xs: Vec<(usize, usize, u32)> = (r.x0..r.x1).map(|x| ax.linear(i64::from(x))).collect();
    for y in r.y0..r.y1 {
        let (sy0, sy1, fy) = ay.linear(i64::from(y));
        let start = y as usize * stride + r.x0 as usize;
        let Some(dst) = target.pixels.get_mut(start..start + cols) else {
            continue;
        };
        for (d, &(sx0, sx1, fx)) in dst.iter_mut().zip(&xs) {
            let (p00, p10, p01, p11) = (px(sx0, sy0), px(sx1, sy0), px(sx0, sy1), px(sx1, sy1));
            let mut c = [0u32; 4];
            for k in 0..4 {
                let top = p00[k] * (256 - fx) + p10[k] * fx;
                let bottom = p01[k] * (256 - fx) + p11[k] * fx;
                c[k] = ((top * (256 - fy) + bottom * fy + (1 << 15)) >> 16).min(255);
            }
            if c[3] != 0 {
                *d = blend(
                    *d,
                    pack(c[3], c[0].min(c[3]), c[1].min(c[3]), c[2].min(c[3])),
                    255,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas(w: u32, h: u32) -> Canvas {
        Canvas::new(w, h).unwrap()
    }

    fn full(c: &Canvas) -> IRect {
        IRect {
            x0: 0,
            y0: 0,
            x1: c.width as i32,
            y1: c.height as i32,
        }
    }

    /// 2×2: red, green / blue, white, all opaque.
    const RGBW: [u8; 16] = [
        255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
    ];

    #[test]
    fn exact_copy_is_nearest() {
        let img = ImagePixels {
            width: 2,
            height: 2,
            rgba: &RGBW,
        };
        let mut c = canvas(4, 4);
        let clip = full(&c);
        draw_image(&mut c, &img, &Rect::from_px(1, 1, 2, 2), clip);
        assert_eq!(c.pixel(1, 1), Some(0xFFFF_0000));
        assert_eq!(c.pixel(2, 1), Some(0xFF00_FF00));
        assert_eq!(c.pixel(1, 2), Some(0xFF00_00FF));
        assert_eq!(c.pixel(2, 2), Some(0xFFFF_FFFF));
        assert_eq!(c.pixel(0, 0), Some(0));
        assert_eq!(c.pixel(3, 3), Some(0));
    }

    #[test]
    fn upscale_bilinear_interpolates_and_clamps() {
        // 2×1 black → white scaled to 4×1: samples at -0.25, 0.25, 0.75, 1.25 source px.
        let rgba = [0, 0, 0, 255, 255, 255, 255, 255];
        let img = ImagePixels {
            width: 2,
            height: 1,
            rgba: &rgba,
        };
        let mut c = canvas(4, 1);
        let clip = full(&c);
        draw_image(&mut c, &img, &Rect::from_px(0, 0, 4, 1), clip);
        let v: Vec<u32> = (0..4).map(|x| c.pixel(x, 0).unwrap() & 0xFF).collect();
        assert_eq!(v, vec![0, 64, 191, 255]);
    }

    #[test]
    fn clip_and_strips_match_full_paint() {
        let mut rgba = Vec::new();
        for i in 0..(5 * 3) {
            let a = (i * 17 % 256) as u8;
            rgba.extend_from_slice(&[a / 2, a / 3, a, a]);
        }
        let img = ImagePixels {
            width: 5,
            height: 3,
            rgba: &rgba,
        };
        let dest = Rect::new(37, -20, 64 * 13 + 5, 64 * 9 + 50);
        let mut whole = canvas(16, 12);
        let clip = full(&whole);
        draw_image(&mut whole, &img, &dest, clip);
        let mut strips = canvas(16, 12);
        for y in 0..12 {
            let row = IRect {
                x0: 0,
                y0: y,
                x1: 16,
                y1: y + 1,
            };
            draw_image(&mut strips, &img, &dest, row);
        }
        assert_eq!(whole.pixels, strips.pixels);
        // A clip limits the pixels touched.
        let mut clipped = canvas(16, 12);
        let small = IRect {
            x0: 3,
            y0: 2,
            x1: 6,
            y1: 5,
        };
        draw_image(&mut clipped, &img, &dest, small);
        for y in 0..12 {
            for x in 0..16 {
                let inside = (3..6).contains(&x) && (2..5).contains(&y);
                let want = if inside { whole.pixel(x, y) } else { Some(0) };
                assert_eq!(clipped.pixel(x, y), want, "({x},{y})");
            }
        }
    }

    #[test]
    fn extremes_and_invalid_never_panic() {
        let img = ImagePixels {
            width: 2,
            height: 2,
            rgba: &RGBW,
        };
        let mut c = canvas(8, 8);
        let clip = full(&c);
        for dest in [
            Rect::new(i32::MIN, i32::MIN, i32::MAX, i32::MAX),
            Rect::new(i32::MAX, i32::MAX, i32::MAX, i32::MAX),
            Rect::new(-1000, -1000, i32::MAX, 1),
            Rect::new(0, 0, 1, 1),
            Rect::new(0, 0, 0, 64),
            Rect::new(0, 0, -64, 64),
        ] {
            draw_image(&mut c, &img, &dest, clip);
        }
        let bad = ImagePixels {
            width: 3,
            height: 3,
            rgba: &RGBW,
        };
        let mut c2 = canvas(8, 8);
        draw_image(&mut c2, &bad, &Rect::from_px(0, 0, 8, 8), clip);
        assert!(c2.pixels.iter().all(|&p| p == 0));
        let empty = IRect::default();
        draw_image(&mut c2, &img, &Rect::from_px(0, 0, 8, 8), empty);
        assert!(c2.pixels.iter().all(|&p| p == 0));
    }

    struct One<'a>(ImagePixels<'a>);

    impl ImageSource for One<'_> {
        fn image(&self, image: u32) -> Option<ImagePixels<'_>> {
            (image == 7).then_some(self.0)
        }
    }

    #[test]
    fn rasterizer_draws_items_inside_clips() {
        use crate::glyph::NoGlyphs;
        use crate::raster::{MAX_CLIP_DEPTH, Rasterizer};
        use resincore_paint::{DisplayList, Item};

        let src = One(ImagePixels {
            width: 2,
            height: 2,
            rgba: &RGBW,
        });
        let paint = |items: Vec<Item>| {
            let mut list = DisplayList::new();
            list.items = items;
            let mut c = canvas(8, 8);
            Rasterizer::new().raster_with_images(
                &list,
                &NoGlyphs,
                &src,
                &mut c,
                Rect::from_px(0, 0, 8, 8),
            );
            c
        };
        let img = |image| Item::Image {
            image,
            dest: Rect::from_px(0, 0, 8, 8),
        };
        // Scaled 4× with bilinear filtering: the corners keep their colours.
        let c = paint(vec![img(7)]);
        assert_eq!(c.pixel(0, 0), Some(0xFFFF_0000));
        assert_eq!(c.pixel(7, 0), Some(0xFF00_FF00));
        assert_eq!(c.pixel(0, 7), Some(0xFF00_00FF));
        assert_eq!(c.pixel(7, 7), Some(0xFFFF_FFFF));
        // Unknown id: nothing.
        assert!(paint(vec![img(8)]).pixels.iter().all(|&p| p == 0));
        // A clip limits it; after PopClip the full image draws again.
        let c = paint(vec![
            Item::PushClip {
                rect: Rect::from_px(2, 2, 3, 3),
            },
            img(7),
            Item::PopClip,
        ]);
        for y in 0..8 {
            for x in 0..8 {
                assert_eq!(
                    c.pixel(x, y).unwrap() != 0,
                    (2..5).contains(&x) && (2..5).contains(&y)
                );
            }
        }
        // An empty clip and a clip deeper than the tracked depth draw nothing.
        let c = paint(vec![
            Item::PushClip {
                rect: Rect::from_px(0, 0, 0, 0),
            },
            img(7),
            Item::PopClip,
        ]);
        assert!(c.pixels.iter().all(|&p| p == 0));
        let mut deep = vec![
            Item::PushClip {
                rect: Rect::from_px(0, 0, 8, 8),
            };
            MAX_CLIP_DEPTH + 1
        ];
        deep.push(img(7));
        assert!(paint(deep).pixels.iter().all(|&p| p == 0));
    }

    #[test]
    fn transparent_pixels_keep_background_and_alpha_blends() {
        // Half-transparent red (premultiplied 128,0,0,128) over opaque white.
        let rgba = [128, 0, 0, 128];
        let img = ImagePixels {
            width: 1,
            height: 1,
            rgba: &rgba,
        };
        let mut c = canvas(2, 1);
        c.pixels = vec![0xFFFF_FFFF; 2];
        let clip = full(&c);
        draw_image(&mut c, &img, &Rect::from_px(0, 0, 1, 1), clip);
        assert_eq!(c.pixel(0, 0), Some(0xFFFF_7F7F));
        assert_eq!(c.pixel(1, 0), Some(0xFFFF_FFFF));
    }
}
