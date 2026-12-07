//! PNG (and the default image of APNG) through the `png` crate (ADR 0020).

use std::io::Cursor;

use png::{BitDepth, ColorType, Decoder, Transformations};

use crate::{Bitmap, ImageError, Limits, alloc_pixels};

/// Bytes the codec may allocate for its own buffers (rows, chunks, the inflate window); the
/// output buffer is ours and checked by [`Limits`] first.
const CODEC_BYTES: usize = 32 << 20;

fn map_err(e: png::DecodingError) -> ImageError {
    match e {
        png::DecodingError::LimitsExceeded => ImageError::TooLarge,
        _ => ImageError::Malformed,
    }
}

fn decoder(bytes: &[u8]) -> Decoder<Cursor<&[u8]>> {
    let mut d = Decoder::new_with_limits(Cursor::new(bytes), png::Limits { bytes: CODEC_BYTES });
    // 8-bit samples, palette and low bit depths expanded, tRNS turned into alpha: the output
    // is Gray, GrayAlpha, Rgb or Rgba at 8 bits, so it is never larger than RGBA8.
    d.set_transformations(Transformations::EXPAND | Transformations::STRIP_16);
    d.set_ignore_text_chunk(true);
    d.set_ignore_iccp_chunk(true);
    d
}

/// `(width, height, frames)` from the headers (reads metadata up to the first image data).
pub(crate) fn probe(bytes: &[u8]) -> Result<(u32, u32, u32), ImageError> {
    let reader = decoder(bytes).read_info().map_err(map_err)?;
    let info = reader.info();
    let frames = info.animation_control.map_or(1, |a| a.num_frames.max(1));
    Ok((info.width, info.height, frames))
}

/// The default image as straight-alpha RGBA8.
pub(crate) fn decode(bytes: &[u8], limits: &Limits) -> Result<Bitmap, ImageError> {
    let mut d = decoder(bytes);
    let header = d.read_header_info().map_err(map_err)?;
    let (width, height) = (header.width, header.height);
    // Check the caps before the codec reads further or anything is allocated.
    limits.check(width, height)?;
    let mut reader = d.read_info().map_err(map_err)?;
    let (color, depth) = reader.output_color_type();
    if depth != BitDepth::Eight {
        return Err(ImageError::Malformed);
    }
    let channels = match color {
        ColorType::Grayscale => 1,
        ColorType::GrayscaleAlpha => 2,
        ColorType::Rgb => 3,
        ColorType::Rgba => 4,
        // EXPAND turns indexed images into Rgb/Rgba.
        ColorType::Indexed => return Err(ImageError::Malformed),
    };
    let len = reader.output_buffer_size().ok_or(ImageError::TooLarge)?;
    let mut raw = alloc_pixels(width, height, channels, limits)?;
    if raw.len() != len {
        return Err(ImageError::Malformed);
    }
    let out = reader.next_frame(&mut raw).map_err(map_err)?;
    if (out.width, out.height) != (width, height) || out.line_size != width as usize * channels {
        // An APNG whose first frame is not the full default image is not expected here (the
        // default image is decoded first); refuse rather than guess.
        return Err(ImageError::Malformed);
    }
    let mut rgba = if channels == 4 {
        raw
    } else {
        let mut rgba = alloc_pixels(width, height, 4, limits)?;
        for (dst, src) in rgba.chunks_exact_mut(4).zip(raw.chunks_exact(channels)) {
            let (r, g, b, a) = match *src {
                [v] => (v, v, v, 255),
                [v, a] => (v, v, v, a),
                [r, g, b] => (r, g, b, 255),
                _ => (0, 0, 0, 0),
            };
            dst.copy_from_slice(&[r, g, b, a]);
        }
        rgba
    };
    rgba.truncate(width as usize * height as usize * 4);
    Ok(Bitmap {
        width,
        height,
        rgba,
    })
}
