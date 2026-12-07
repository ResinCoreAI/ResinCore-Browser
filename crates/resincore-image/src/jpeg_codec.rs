//! JPEG through `zune-jpeg` (ADR 0020), built without its SIMD features so the pixels are the
//! same on every CPU. `zune-jpeg` 0.5.15 has no scaled IDCT, so reduction to display size is
//! the box filter's job.

use zune_jpeg::JpegDecoder;
use zune_jpeg::errors::DecodeErrors;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

use crate::{Bitmap, ImageError, Limits, alloc_pixels};

/// Most progressive scans read (the codec's own default is far higher; real images use < 20).
const MAX_SCANS: usize = 128;

fn map_err(e: DecodeErrors) -> ImageError {
    match e {
        DecodeErrors::Unsupported(_) => ImageError::Unsupported,
        DecodeErrors::LargeDimensions(_) => ImageError::TooLarge,
        _ => ImageError::Malformed,
    }
}

/// Options; the codec's own size limit is its format maximum (65,535): our [`Limits`] are
/// checked on the header, so an oversized image is `TooLarge` rather than a codec error.
fn options() -> DecoderOptions {
    let side = usize::from(u16::MAX);
    DecoderOptions::default()
        .set_strict_mode(false)
        .set_max_width(side)
        .set_max_height(side)
        .jpeg_set_max_scans(MAX_SCANS)
        .jpeg_set_out_colorspace(ColorSpace::RGBA)
}

/// Coded `(width, height)` from the frame header (before EXIF orientation).
pub(crate) fn probe(bytes: &[u8]) -> Result<(u32, u32), ImageError> {
    let mut d = JpegDecoder::new_with_options(ZCursor::new(bytes), options());
    d.decode_headers().map_err(map_err)?;
    let (w, h) = d.dimensions().ok_or(ImageError::Malformed)?;
    Ok((
        u32::try_from(w).map_err(|_| ImageError::TooLarge)?,
        u32::try_from(h).map_err(|_| ImageError::TooLarge)?,
    ))
}

/// The image as RGBA8 (opaque), in coded orientation.
pub(crate) fn decode(bytes: &[u8], limits: &Limits) -> Result<Bitmap, ImageError> {
    let mut d = JpegDecoder::new_with_options(ZCursor::new(bytes), options());
    d.decode_headers().map_err(map_err)?;
    let (w, h) = d.dimensions().ok_or(ImageError::Malformed)?;
    let width = u32::try_from(w).map_err(|_| ImageError::TooLarge)?;
    let height = u32::try_from(h).map_err(|_| ImageError::TooLarge)?;
    limits.check(width, height)?;
    let mut rgba = alloc_pixels(width, height, 4, limits)?;
    if d.output_buffer_size() != Some(rgba.len()) {
        return Err(ImageError::Malformed);
    }
    d.decode_into(&mut rgba).map_err(map_err)?;
    Ok(Bitmap {
        width,
        height,
        rgba,
    })
}
