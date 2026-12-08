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

/// The first frame (composited on a transparent canvas) as straight-alpha RGBA8, and whether
/// it is opaque (no alpha channel: every alpha byte is 255, nothing to premultiply).
pub(crate) fn decode(bytes: &[u8], limits: &Limits) -> Result<(Bitmap, bool), ImageError> {
    let mut d = decoder(bytes)?;
    let (width, height) = d.dimensions();
    limits.check(width, height)?;
    let opaque = !d.has_alpha();
    let mut rgba = alloc_pixels(width, height, 4, limits)?;
    // Without alpha the codec writes RGB: into the front of the RGBA buffer, widened in place
    // afterwards (one buffer, no second allocation and copy).
    let raw_len = if opaque {
        rgba.len() / 4 * 3
    } else {
        rgba.len()
    };
    if d.output_buffer_size() != Some(raw_len) {
        return Err(ImageError::Malformed);
    }
    d.read_image(&mut rgba[..raw_len]).map_err(map_err)?;
    if opaque {
        rgb_to_rgba_in_place(&mut rgba);
    }
    Ok((
        Bitmap {
            width,
            height,
            rgba,
        },
        opaque,
    ))
}

/// Widens packed RGB in the first three quarters of `buf` to RGBA with alpha 255, in place.
/// Pixels are moved from the last to the first: pixel `i` goes from `3i` to `4i`, and every
/// byte still to be read lies below `3i`, so nothing is overwritten before it is read.
fn rgb_to_rgba_in_place(buf: &mut [u8]) {
    let n = buf.len() / 4;
    for i in (0..n).rev() {
        let (s, d) = (3 * i, 4 * i);
        let (r, g, b) = (buf[s], buf[s + 1], buf[s + 2]);
        buf[d] = r;
        buf[d + 1] = g;
        buf[d + 2] = b;
        buf[d + 3] = 255;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn widening_in_place_matches_a_copy() {
        let n = 37;
        let rgb: Vec<u8> = (0..n * 3).map(|i| (i * 7 % 251) as u8).collect();
        let mut buf = vec![0u8; n * 4];
        buf[..n * 3].copy_from_slice(&rgb);
        super::rgb_to_rgba_in_place(&mut buf);
        let want: Vec<u8> = rgb
            .chunks_exact(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect();
        assert_eq!(buf, want);
    }
}
