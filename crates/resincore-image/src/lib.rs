//! Image decoding (phase-3 design §7): PNG, JPEG and WebP through the codecs the plan allows
//! (ADR 0020), GIF (first frame) written here, with pixel and byte limits and decoding at
//! display size.
//!
//! - [`probe`] reads only headers and returns the size layout needs ([`ImageInfo`]).
//! - [`decode`] returns a [`Bitmap`]: RGBA8, premultiplied alpha, rows top to bottom.
//! - Every decode is checked against [`Limits`] from the header **before** any pixel buffer
//!   is allocated: side ≤ 16,384 px, ≤ 64 Mi pixels, ≤ 256 MiB of decoded pixels. Over a
//!   limit = [`ImageError::TooLarge`]; there is no clock-based limit, so results are
//!   deterministic.
//! - JPEG EXIF orientation is applied (`image-orientation: from-image`); [`probe`] reports the
//!   oriented size.
//! - With a `target` size the bitmap is reduced to at most that size by an integer box filter
//!   ([`resample`]) whose output is identical on every OS and CPU. None of the codecs in use
//!   can reduce at decode time (`zune-jpeg` 0.5.15 has no scaled IDCT), so every format goes
//!   through the box filter.
//! - No codec type is visible outside this crate, so a codec can be replaced without touching
//!   callers. No colour management in phase 3 (ICC and gAMA are ignored).
//!
//! Nothing here panics on input in our own code; the codecs are fuzzed through the same entry
//! points (`fuzz/fuzz_targets/image_*.rs`, [`fuzzing`]).

mod exif;
mod gif;
mod jpeg_codec;
mod png_codec;
pub mod resample;
mod webp_codec;

#[doc(hidden)]
pub mod fuzzing;

use std::fmt;

/// Largest side of a decoded image in pixels (design §7).
pub const MAX_SIDE: u32 = 16_384;
/// Most pixels of a decoded image (design §7: 64 M).
pub const MAX_PIXELS: u64 = 64 << 20;
/// Most bytes of decoded RGBA8 pixels of one image (design §7: 256 MiB).
pub const MAX_DECODED_BYTES: u64 = 256 << 20;

/// An image container format.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Format {
    /// PNG (and the first frame of APNG).
    Png,
    /// JPEG (baseline and progressive, as the codec supports).
    Jpeg,
    /// WebP, lossy or lossless (first frame of an animation).
    WebP,
    /// GIF 87a/89a (first frame).
    Gif,
}

impl Format {
    /// The format of `bytes` by its signature, or `None`.
    pub fn sniff(bytes: &[u8]) -> Option<Format> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Format::Png)
        } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            Some(Format::Jpeg)
        } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            Some(Format::Gif)
        } else if bytes.len() >= 12
            && bytes.starts_with(b"RIFF")
            && bytes.get(8..12) == Some(b"WEBP")
        {
            Some(Format::WebP)
        } else {
            None
        }
    }
}

/// What [`probe`] learns from the headers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ImageInfo {
    /// Width in pixels as displayed (after EXIF orientation).
    pub width: u32,
    /// Height in pixels as displayed (after EXIF orientation).
    pub height: u32,
    /// Container format.
    pub format: Format,
    /// Frames (1 for a still image; only the first is decoded in phase 3).
    pub frames: u32,
}

/// Resource limits of one decode (design §7). [`Limits::default`] gives the design caps;
/// smaller values are for tests, fuzzing and memory pressure.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Limits {
    /// Largest width or height in pixels.
    pub max_side: u32,
    /// Most pixels (`width * height`).
    pub max_pixels: u64,
    /// Most bytes of decoded RGBA8 (`width * height * 4`).
    pub max_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_side: MAX_SIDE,
            max_pixels: MAX_PIXELS,
            max_bytes: MAX_DECODED_BYTES,
        }
    }
}

impl Limits {
    /// `Ok` if a `width × height` image may be decoded under these limits.
    pub fn check(&self, width: u32, height: u32) -> Result<(), ImageError> {
        if width == 0 || height == 0 {
            return Err(ImageError::Malformed);
        }
        let pixels = u64::from(width) * u64::from(height);
        let side = self.max_side.min(MAX_SIDE);
        if width > side
            || height > side
            || pixels > self.max_pixels.min(MAX_PIXELS)
            || pixels * 4 > self.max_bytes.min(MAX_DECODED_BYTES)
        {
            return Err(ImageError::TooLarge);
        }
        Ok(())
    }
}

/// Why an image could not be decoded. The page shows a placeholder for every error.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ImageError {
    /// Not a format this crate decodes (by signature).
    UnknownFormat,
    /// A known format using a feature the codec does not support (e.g. arithmetic-coded or
    /// 12-bit JPEG).
    Unsupported,
    /// Over a [`Limits`] cap (design §7).
    TooLarge,
    /// Corrupt or truncated data.
    Malformed,
}

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ImageError::UnknownFormat => "unknown image format",
            ImageError::Unsupported => "unsupported image feature",
            ImageError::TooLarge => "image over the size limits",
            ImageError::Malformed => "corrupt image data",
        })
    }
}

impl std::error::Error for ImageError {}

/// Decoded pixels: RGBA8 with **premultiplied** alpha, rows top to bottom, no padding.
#[derive(Clone, PartialEq, Eq)]
pub struct Bitmap {
    /// Width in pixels (≥ 1).
    pub width: u32,
    /// Height in pixels (≥ 1).
    pub height: u32,
    /// `width * height * 4` bytes.
    pub rgba: Vec<u8>,
}

impl fmt::Debug for Bitmap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Bitmap")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("bytes", &self.rgba.len())
            .finish()
    }
}

impl Bitmap {
    /// Bytes of pixel data.
    pub fn byte_len(&self) -> usize {
        self.rgba.len()
    }
}

/// Reads the headers of `bytes` (no pixel data is decoded) and returns the displayed size.
/// The size is not checked against [`Limits`]; [`decode`] does that.
pub fn probe(bytes: &[u8]) -> Result<ImageInfo, ImageError> {
    let format = Format::sniff(bytes).ok_or(ImageError::UnknownFormat)?;
    let (width, height, frames) = match format {
        Format::Png => png_codec::probe(bytes)?,
        Format::Jpeg => {
            let (w, h) = jpeg_codec::probe(bytes)?;
            if exif::jpeg_orientation(bytes).swaps_axes() {
                (h, w, 1)
            } else {
                (w, h, 1)
            }
        }
        Format::WebP => webp_codec::probe(bytes)?,
        Format::Gif => gif::probe(bytes)?,
    };
    if width == 0 || height == 0 {
        return Err(ImageError::Malformed);
    }
    Ok(ImageInfo {
        width,
        height,
        format,
        frames: frames.max(1),
    })
}

/// Decodes the first frame of `bytes` to a premultiplied RGBA8 [`Bitmap`].
///
/// `target`: the display size in pixels, if known. The result is then at most
/// `min(target, natural)` on each axis (a zero target side counts as 1), reduced by the
/// deterministic box filter of [`resample`]; images are never enlarged here (the rasterizer
/// scales into the destination). The size before reduction must pass `limits`.
pub fn decode(
    bytes: &[u8],
    target: Option<(u32, u32)>,
    limits: &Limits,
) -> Result<Bitmap, ImageError> {
    let format = Format::sniff(bytes).ok_or(ImageError::UnknownFormat)?;
    // `premultiplied`: nothing left to premultiply — GIF pixels are produced premultiplied
    // (alpha is 0 or 255), and JPEG and WebP without alpha are opaque.
    let (mut bitmap, premultiplied) = match format {
        Format::Png => (png_codec::decode(bytes, limits)?, false),
        Format::Jpeg => {
            let b = jpeg_codec::decode(bytes, limits)?;
            (exif::apply(exif::jpeg_orientation(bytes), b), true)
        }
        Format::WebP => webp_codec::decode(bytes, limits)?,
        Format::Gif => (gif::decode(bytes, limits)?, true),
    };
    if !premultiplied {
        premultiply_in_place(&mut bitmap.rgba);
    }
    if let Some((tw, th)) = target {
        let w = tw.clamp(1, bitmap.width);
        let h = th.clamp(1, bitmap.height);
        if (w, h) != (bitmap.width, bitmap.height) {
            bitmap = resample::box_reduce(&bitmap, w, h).ok_or(ImageError::Malformed)?;
        }
    }
    Ok(bitmap)
}

/// `round(c * a / 255)` exactly, integer only (the same rounding as `resincore-gfx`).
#[inline]
pub(crate) fn mul255(c: u8, a: u8) -> u8 {
    let t = u32::from(c) * u32::from(a) + 128;
    ((t + (t >> 8)) >> 8) as u8
}

/// Converts straight-alpha RGBA8 to premultiplied in place.
pub(crate) fn premultiply_in_place(rgba: &mut [u8]) {
    for px in rgba.chunks_exact_mut(4) {
        let a = px[3];
        if a == 255 {
            continue;
        }
        px[0] = mul255(px[0], a);
        px[1] = mul255(px[1], a);
        px[2] = mul255(px[2], a);
    }
}

/// A zeroed buffer of `width * height * channels` bytes, after checking `limits` (so callers
/// never allocate before the check).
pub(crate) fn alloc_pixels(
    width: u32,
    height: u32,
    channels: usize,
    limits: &Limits,
) -> Result<Vec<u8>, ImageError> {
    limits.check(width, height)?;
    let len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(channels))
        .ok_or(ImageError::TooLarge)?;
    Ok(vec![0; len])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniff_signatures() {
        assert_eq!(Format::sniff(b"\x89PNG\r\n\x1a\nrest"), Some(Format::Png));
        assert_eq!(Format::sniff(&[0xFF, 0xD8, 0xFF, 0xE0]), Some(Format::Jpeg));
        assert_eq!(Format::sniff(b"GIF89a"), Some(Format::Gif));
        assert_eq!(Format::sniff(b"GIF87a"), Some(Format::Gif));
        assert_eq!(Format::sniff(b"RIFF\0\0\0\0WEBPVP8 "), Some(Format::WebP));
        assert_eq!(Format::sniff(b"RIFF\0\0\0\0WAVE"), None);
        assert_eq!(Format::sniff(b""), None);
        assert_eq!(
            decode(b"BM", None, &Limits::default()),
            Err(ImageError::UnknownFormat)
        );
        assert_eq!(probe(b"hello"), Err(ImageError::UnknownFormat));
    }

    #[test]
    fn limits_caps() {
        let l = Limits::default();
        assert_eq!(l.check(16_384, 4_096), Ok(()));
        assert_eq!(l.check(16_385, 1), Err(ImageError::TooLarge));
        assert_eq!(l.check(1, 16_385), Err(ImageError::TooLarge));
        // 16384 × 16384 = 256 Mi pixels: over the 64 Mi pixel cap.
        assert_eq!(l.check(16_384, 16_384), Err(ImageError::TooLarge));
        assert_eq!(l.check(8_192, 8_192), Ok(()));
        assert_eq!(l.check(8_192, 8_193), Err(ImageError::TooLarge));
        assert_eq!(l.check(0, 5), Err(ImageError::Malformed));
        // Larger caller limits never exceed the design caps.
        let loose = Limits {
            max_side: u32::MAX,
            max_pixels: u64::MAX,
            max_bytes: u64::MAX,
        };
        assert_eq!(loose.check(16_385, 1), Err(ImageError::TooLarge));
        assert_eq!(loose.check(8_192, 8_193), Err(ImageError::TooLarge));
        // The byte cap binds on its own.
        let bytes = Limits {
            max_bytes: 400,
            ..Limits::default()
        };
        assert_eq!(bytes.check(10, 10), Ok(()));
        assert_eq!(bytes.check(10, 11), Err(ImageError::TooLarge));
    }

    #[test]
    fn premultiply_rounds_like_gfx() {
        assert_eq!(mul255(255, 255), 255);
        assert_eq!(mul255(255, 0), 0);
        assert_eq!(mul255(255, 128), 128);
        assert_eq!(mul255(1, 127), 0);
        assert_eq!(mul255(1, 128), 1);
        for c in 0..=255u8 {
            for a in 0..=255u8 {
                let exact = (u32::from(c) * u32::from(a) * 2 + 255) / 510;
                assert_eq!(u32::from(mul255(c, a)), exact, "{c} {a}");
            }
        }
        let mut px = [200, 100, 50, 128, 1, 2, 3, 255];
        premultiply_in_place(&mut px);
        assert_eq!(px, [100, 50, 25, 128, 1, 2, 3, 255]);
    }
}
