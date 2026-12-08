//! Images (ISO 32000-1 §8.9): image XObjects and inline images. 1/2/4/8/16-bit samples in
//! any supported colour space with `/Decode`, stencil masks (`/ImageMask`) painted in the
//! fill colour, JPEG (`DCTDecode`) through `resincore-image`, and `/SMask` or a stencil
//! `/Mask` as alpha. Output is premultiplied RGBA.

use std::sync::Arc;

use crate::color::{ColorSpace, color_space};
use crate::document::Document;
use crate::filter::Decoded;
use crate::object::{Dict, Object};

/// Premultiplied RGBA pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rgba {
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
    /// `width * height * 4` bytes.
    pub data: Vec<u8>,
}

struct Bits<'a> {
    d: &'a [u8],
    pos: usize,
    bit: u32,
}

impl Bits<'_> {
    fn read(&mut self, n: u32) -> u32 {
        if n == 8 {
            let v = self.d.get(self.pos).copied().unwrap_or(0);
            self.pos += 1;
            return u32::from(v);
        }
        if n == 16 {
            let v = u32::from(self.d.get(self.pos).copied().unwrap_or(0)) << 8
                | u32::from(self.d.get(self.pos + 1).copied().unwrap_or(0));
            self.pos += 2;
            return v;
        }
        let mut v = 0;
        for _ in 0..n {
            let byte = self.d.get(self.pos).copied().unwrap_or(0);
            v = v << 1 | u32::from(byte >> (7 - self.bit) & 1);
            self.bit += 1;
            if self.bit == 8 {
                self.bit = 0;
                self.pos += 1;
            }
        }
        v
    }

    fn next_row(&mut self) {
        if self.bit != 0 {
            self.bit = 0;
            self.pos += 1;
        }
    }
}

fn num(doc: &Document, d: &Dict, keys: &[&[u8]]) -> Option<i64> {
    d.get2(keys)
        .map(|o| doc.resolve(o))
        .and_then(|o| o.as_i64())
}

/// Decodes one image. `fill` is the current fill colour (for stencil masks); `res` the
/// resources (for named colour spaces of inline images).
pub fn decode(
    doc: &Document,
    dict: &Dict,
    data: &Decoded,
    res: Option<&Dict>,
    fill: [f32; 3],
    depth: u32,
) -> Option<Rgba> {
    let w = num(doc, dict, &[b"Width", b"W"])?;
    let h = num(doc, dict, &[b"Height", b"H"])?;
    if w < 1 || h < 1 || w > 1 << 16 || h > 1 << 16 {
        return None;
    }
    let (w, h) = (w as u32, h as u32);
    if u64::from(w) * u64::from(h) > doc.limits.max_image_pixels {
        return None;
    }
    let decode_arr: Option<Vec<f32>> = dict
        .get2(&[b"Decode", b"D"])
        .map(|o| doc.resolve(o))
        .and_then(|o| {
            o.as_array()
                .map(|a| a.iter().map(|v| v.as_f64().unwrap_or(0.0) as f32).collect())
        });
    let is_mask = dict
        .get2(&[b"ImageMask", b"IM"])
        .map(|o| doc.resolve(o))
        .and_then(|o| o.as_bool())
        .unwrap_or(false);
    let mut out = if is_mask {
        let inverted = decode_arr.as_ref().is_some_and(|d| d.first() == Some(&1.0));
        let mut bits = Bits {
            d: &data.data,
            pos: 0,
            bit: 0,
        };
        let mut px = Vec::with_capacity(w as usize * h as usize * 4);
        let c = fill.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
        for _ in 0..h {
            for _ in 0..w {
                let paint = (bits.read(1) == 0) != inverted;
                if paint {
                    px.extend_from_slice(&[c[0], c[1], c[2], 255]);
                } else {
                    px.extend_from_slice(&[0, 0, 0, 0]);
                }
            }
            bits.next_row();
        }
        Rgba {
            width: w,
            height: h,
            data: px,
        }
    } else if data.jpeg {
        let lim = resincore_image::Limits {
            max_pixels: doc.limits.max_image_pixels,
            ..resincore_image::Limits::default()
        };
        let bm = resincore_image::decode(&data.data, None, &lim).ok()?;
        Rgba {
            width: bm.width,
            height: bm.height,
            data: bm.rgba,
        }
    } else {
        let cs = match dict.get2(&[b"ColorSpace", b"CS"]) {
            Some(o) => color_space(doc, o, res, 0),
            None => ColorSpace::Gray,
        };
        let bpc = num(doc, dict, &[b"BitsPerComponent", b"BPC"]).unwrap_or(8);
        if ![1, 2, 4, 8, 16].contains(&bpc) {
            return None;
        }
        let bpc = bpc as u32;
        let n = cs.n();
        let max = ((1u32 << bpc) - 1) as f32;
        let ranges: Vec<(f32, f32)> = (0..n)
            .map(|k| {
                let def = match cs {
                    ColorSpace::Indexed(..) => (0.0, max),
                    _ => (0.0, 1.0),
                };
                match &decode_arr {
                    Some(d) if d.len() >= 2 * n => (d[2 * k], d[2 * k + 1]),
                    _ => def,
                }
            })
            .collect();
        let mut bits = Bits {
            d: &data.data,
            pos: 0,
            bit: 0,
        };
        let mut px = Vec::with_capacity(w as usize * h as usize * 4);
        let mut comps = vec![0f32; n];
        // Fast path: 8-bit gray / RGB with the default decode.
        let plain = bpc == 8 && decode_arr.is_none();
        for _ in 0..h {
            for _ in 0..w {
                if plain && matches!(cs, ColorSpace::Rgb) {
                    let r = bits.read(8) as u8;
                    let g = bits.read(8) as u8;
                    let b = bits.read(8) as u8;
                    px.extend_from_slice(&[r, g, b, 255]);
                    continue;
                }
                if plain && matches!(cs, ColorSpace::Gray) {
                    let v = bits.read(8) as u8;
                    px.extend_from_slice(&[v, v, v, 255]);
                    continue;
                }
                for (k, c) in comps.iter_mut().enumerate() {
                    let s = bits.read(bpc) as f32;
                    let (lo, hi) = ranges[k];
                    *c = lo + s * (hi - lo) / max;
                }
                let rgb = cs.rgb(&comps).unwrap_or([0.0; 3]);
                px.extend_from_slice(&[
                    (rgb[0] * 255.0).round() as u8,
                    (rgb[1] * 255.0).round() as u8,
                    (rgb[2] * 255.0).round() as u8,
                    255,
                ]);
            }
            bits.next_row();
        }
        Rgba {
            width: w,
            height: h,
            data: px,
        }
    };
    // Soft mask or stencil mask as alpha.
    if !is_mask && depth == 0 {
        let alpha = match dict.get(b"SMask").map(|o| doc.resolve(o)) {
            Some(Object::Stream(s)) => {
                alpha_of(doc, &s.dict, &doc.decode(&s).ok()?, false).map(|a| (a, false))
            }
            _ => match dict.get(b"Mask").map(|o| doc.resolve(o)) {
                Some(Object::Stream(s)) => {
                    alpha_of(doc, &s.dict, &doc.decode(&s).ok()?, true).map(|a| (a, true))
                }
                _ => None,
            },
        };
        if let Some((a, stencil)) = alpha {
            apply_alpha(&mut out, &a, stencil);
        }
    }
    if !is_mask {
        // Premultiply (alpha may have changed above).
        for p in out.data.chunks_exact_mut(4) {
            let a = u16::from(p[3]);
            if a < 255 {
                for c in &mut p[..3] {
                    *c = ((u16::from(*c) * a + 127) / 255) as u8;
                }
            }
        }
    }
    Some(out)
}

/// An alpha channel from a soft mask (grey image) or a stencil mask (1 = masked out).
fn alpha_of(doc: &Document, dict: &Dict, data: &Decoded, stencil: bool) -> Option<Rgba> {
    let mut d = dict.clone();
    if stencil {
        // Decode the stencil as an image mask: painted (alpha 255) where the sample is 0.
        d.0.retain(|(k, _)| &**k != b"ImageMask");
        d.0.push((Arc::from(&b"ImageMask"[..]), Object::Bool(true)));
    } else {
        d.0.retain(|(k, _)| &**k != b"ColorSpace");
        d.0.push((
            Arc::from(&b"ColorSpace"[..]),
            Object::Name(Arc::from(&b"DeviceGray"[..])),
        ));
    }
    let img = decode(doc, &d, data, None, [1.0; 3], 1)?;
    Some(img)
}

/// Sets `img`'s alpha from `mask` (scaled to fit): a soft mask's grey value, or a stencil
/// mask's coverage.
fn apply_alpha(img: &mut Rgba, mask: &Rgba, stencil: bool) {
    let (w, h) = (img.width as usize, img.height as usize);
    let (mw, mh) = (mask.width as usize, mask.height as usize);
    if mw == 0 || mh == 0 {
        return;
    }
    for y in 0..h {
        let my = (y * mh / h).min(mh - 1);
        for x in 0..w {
            let mx = (x * mw / w).min(mw - 1);
            let m = &mask.data[(my * mw + mx) * 4..];
            let a = if stencil { m[3] } else { m[0] };
            img.data[(y * w + x) * 4 + 3] = a;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bit_reader() {
        let mut b = Bits {
            d: &[0b1010_0000, 0xFF],
            pos: 0,
            bit: 0,
        };
        assert_eq!(b.read(1), 1);
        assert_eq!(b.read(2), 1);
        b.next_row();
        assert_eq!(b.read(4), 15);
    }
}
