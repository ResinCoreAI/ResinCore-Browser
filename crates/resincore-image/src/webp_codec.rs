//! WebP (lossy, lossless, extended; first frame of an animation) through `image-webp`
//! (ADR 0020).

use std::io::Cursor;

use image_webp::{DecodingError, WebPDecoder};

use crate::{Bitmap, ImageError, Limits, alloc_pixels};

/// Bytes the codec may allocate for metadata chunks it reads on request.
const CODEC_BYTES: usize = 16 << 20;

fn map_err(e: DecodingError) -> ImageError {
    match e {
        DecodingError::ImageTooLarge | DecodingError::MemoryLimitExceeded => ImageError::TooLarge,
        _ => ImageError::Malformed,
    }
}

fn decoder(bytes: &[u8]) -> Result<WebPDecoder<Cursor<&[u8]>>, ImageError> {
    let mut d = WebPDecoder::new(Cursor::new(bytes)).map_err(map_err)?;
    d.set_memory_limit(CODEC_BYTES);
    Ok(d)
}

/// `(width, height, frames)` from the RIFF headers.
pub(crate) fn probe(bytes: &[u8]) -> Result<(u32, u32, u32), ImageError> {
    let d = decoder(bytes)?;
    let (w, h) = d.dimensions();
    let frames = if d.is_animated() { d.num_frames() } else { 1 };
    Ok((w, h, frames))
}

/// The first frame (composited on a transparent canvas) as straight-alpha RGBA8.
pub(crate) fn decode(bytes: &[u8], limits: &Limits) -> Result<Bitmap, ImageError> {
    let mut d = decoder(bytes)?;
    let (width, height) = d.dimensions();
    limits.check(width, height)?;
    let channels = if d.has_alpha() { 4 } else { 3 };
    let mut raw = alloc_pixels(width, height, channels, limits)?;
    if d.output_buffer_size() != Some(raw.len()) {
        return Err(ImageError::Malformed);
    }
    d.read_image(&mut raw).map_err(map_err)?;
    let rgba = if channels == 4 {
        raw
    } else {
        let mut rgba = alloc_pixels(width, height, 4, limits)?;
        for (dst, src) in rgba.chunks_exact_mut(4).zip(raw.chunks_exact(3)) {
            dst[..3].copy_from_slice(src);
            dst[3] = 255;
        }
        rgba
    };
    Ok(Bitmap {
        width,
        height,
        rgba,
    })
}
