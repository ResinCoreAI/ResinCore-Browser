//! Shared helpers of the resincore-render tests: a test-only PNG decoder (a copy of the one in
//! resincore-gfx's tests, independent of both PNG encoders).

#![allow(dead_code)]

use resincore_inflate::{Format, Inflater, Status};

/// A decoded 8-bit RGBA image (straight alpha).
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Minimal PNG decoder for tests: 8-bit RGBA or RGB, non-interlaced, all five filters, CRCs
/// checked with `resincore-inflate`'s CRC-32 (independent of the encoder under test).
pub fn decode_png(data: &[u8]) -> Result<Image, String> {
    let sig = b"\x89PNG\r\n\x1a\n";
    if data.len() < 8 || &data[..8] != sig {
        return Err("bad signature".into());
    }
    let mut pos = 8;
    let (mut width, mut height, mut channels) = (0u32, 0u32, 0usize);
    let mut idat = Vec::new();
    let mut seen_end = false;
    while pos + 12 <= data.len() {
        let len = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        let kind = &data[pos + 4..pos + 8];
        let body_end = pos + 8 + len;
        if body_end + 4 > data.len() {
            return Err("truncated chunk".into());
        }
        let body = &data[pos + 8..body_end];
        let crc = u32::from_be_bytes(data[body_end..body_end + 4].try_into().unwrap());
        if resincore_inflate::crc32(0, &data[pos + 4..body_end]) != crc {
            return Err(format!("bad CRC in {}", String::from_utf8_lossy(kind)));
        }
        match kind {
            b"IHDR" => {
                width = u32::from_be_bytes(body[0..4].try_into().unwrap());
                height = u32::from_be_bytes(body[4..8].try_into().unwrap());
                let (depth, color, interlace) = (body[8], body[9], body[12]);
                if depth != 8 || interlace != 0 {
                    return Err("unsupported depth/interlace".into());
                }
                channels = match color {
                    6 => 4,
                    2 => 3,
                    _ => return Err(format!("unsupported colour type {color}")),
                };
            }
            b"IDAT" => idat.extend_from_slice(body),
            b"IEND" => {
                seen_end = true;
                break;
            }
            _ => {}
        }
        pos = body_end + 4;
    }
    if !seen_end || channels == 0 {
        return Err("missing IHDR or IEND".into());
    }
    let row = 1 + channels * width as usize;
    let mut raw = vec![0u8; row * height as usize];
    let mut inf = Inflater::new(Format::Zlib);
    let p = inf
        .inflate(&idat, &mut raw, true)
        .map_err(|e| e.to_string())?;
    if p.status != Status::Done || p.produced != raw.len() {
        return Err(format!("inflate: {:?}, {} bytes", p.status, p.produced));
    }
    // Unfilter.
    let bpp = channels;
    let mut out = vec![0u8; channels * width as usize * height as usize];
    let stride = channels * width as usize;
    for y in 0..height as usize {
        let filter = raw[y * row];
        for x in 0..stride {
            let cur = raw[y * row + 1 + x];
            let a = if x >= bpp {
                out[y * stride + x - bpp]
            } else {
                0
            } as i32;
            let b = if y > 0 { out[(y - 1) * stride + x] } else { 0 } as i32;
            let c = if x >= bpp && y > 0 {
                out[(y - 1) * stride + x - bpp]
            } else {
                0
            } as i32;
            let pred = match filter {
                0 => 0,
                1 => a,
                2 => b,
                3 => (a + b) / 2,
                4 => {
                    let p = a + b - c;
                    let (pa, pb, pc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
                    if pa <= pb && pa <= pc {
                        a
                    } else if pb <= pc {
                        b
                    } else {
                        c
                    }
                }
                f => return Err(format!("bad filter {f}")),
            };
            out[y * stride + x] = (cur as i32 + pred) as u8;
        }
    }
    let rgba = if channels == 4 {
        out
    } else {
        out.chunks(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect()
    };
    Ok(Image {
        width,
        height,
        rgba,
    })
}
