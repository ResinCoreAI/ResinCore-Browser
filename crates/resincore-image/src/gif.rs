//! GIF 87a/89a, first frame only (design §7, §23 item 1; animation is phase 5). Written here
//! instead of adding a crate (ADR 0020).
//!
//! - The canvas is the logical screen. If the first frame is larger than the screen the canvas
//!   becomes the frame's size at offset 0 (what browsers do); otherwise the frame is placed at
//!   its offset and clipped to the screen. Pixels the frame does not cover are transparent.
//! - Colours come from the local colour table, else the global one; a frame with neither is
//!   malformed. The Graphic Control Extension's transparent index gives alpha 0. An index past
//!   the end of the table is transparent.
//! - LZW: variable code width up to 12 bits, clear and end codes, the `KwKwK` case, and a full
//!   table that is not cleared ("deferred clear") keeps decoding at 12 bits. Strings are
//!   expanded iteratively. An invalid code or truncated data ends decoding: rows decoded so far
//!   are kept (browsers show partial GIFs), and a frame with no decoded pixel is malformed.
//! - Interlaced frames are de-interlaced (passes 8/8/4/2).
//!
//! Output is premultiplied already (alpha is 0 or 255, and transparent pixels are zero).

use crate::{Bitmap, ImageError, Limits, alloc_pixels};

/// Most blocks (extensions and frames) walked by [`probe`] when counting frames.
const MAX_BLOCKS: usize = 1 << 20;
/// LZW table size (12-bit codes).
const TABLE: usize = 4096;

/// A cursor over the file.
struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn u8(&mut self) -> Option<u8> {
        let v = *self.data.get(self.pos)?;
        self.pos += 1;
        Some(v)
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from(self.u8()?) | (u16::from(self.u8()?) << 8))
    }

    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.data.get(self.pos..self.pos.checked_add(n)?)?;
        self.pos += n;
        Some(s)
    }

    /// Skips data sub-blocks up to and including the terminator.
    fn skip_sub_blocks(&mut self) -> Option<()> {
        loop {
            let n = usize::from(self.u8()?);
            if n == 0 {
                return Some(());
            }
            self.bytes(n)?;
        }
    }
}

/// The logical screen and global colour table.
struct Header<'a> {
    width: u16,
    height: u16,
    global: Option<&'a [u8]>,
}

fn header<'a>(r: &mut Reader<'a>) -> Result<Header<'a>, ImageError> {
    let sig = r.bytes(6).ok_or(ImageError::Malformed)?;
    if sig != b"GIF87a" && sig != b"GIF89a" {
        return Err(ImageError::UnknownFormat);
    }
    let width = r.u16().ok_or(ImageError::Malformed)?;
    let height = r.u16().ok_or(ImageError::Malformed)?;
    let packed = r.u8().ok_or(ImageError::Malformed)?;
    let _background = r.u8().ok_or(ImageError::Malformed)?;
    let _aspect = r.u8().ok_or(ImageError::Malformed)?;
    let global = if packed & 0x80 != 0 {
        let n = 3usize << ((packed & 7) + 1);
        Some(r.bytes(n).ok_or(ImageError::Malformed)?)
    } else {
        None
    };
    Ok(Header {
        width,
        height,
        global,
    })
}

/// The first frame's descriptor and where its image data starts.
struct Frame<'a> {
    left: u16,
    top: u16,
    width: u16,
    height: u16,
    interlaced: bool,
    local: Option<&'a [u8]>,
    transparent: Option<u8>,
    /// LZW minimum code size.
    min_code: u8,
}

/// Walks extensions up to the first image descriptor.
fn first_frame<'a>(r: &mut Reader<'a>) -> Result<Frame<'a>, ImageError> {
    let mut transparent = None;
    for _ in 0..MAX_BLOCKS {
        match r.u8().ok_or(ImageError::Malformed)? {
            0x21 => {
                let label = r.u8().ok_or(ImageError::Malformed)?;
                if label == 0xF9 {
                    // Graphic Control Extension: size, packed, delay, transparent index.
                    let size = r.u8().ok_or(ImageError::Malformed)?;
                    let body = r.bytes(usize::from(size)).ok_or(ImageError::Malformed)?;
                    if let [packed, _, _, index, ..] = *body {
                        transparent = (packed & 1 != 0).then_some(index);
                    }
                }
                r.skip_sub_blocks().ok_or(ImageError::Malformed)?;
            }
            0x2C => {
                let left = r.u16().ok_or(ImageError::Malformed)?;
                let top = r.u16().ok_or(ImageError::Malformed)?;
                let width = r.u16().ok_or(ImageError::Malformed)?;
                let height = r.u16().ok_or(ImageError::Malformed)?;
                let packed = r.u8().ok_or(ImageError::Malformed)?;
                let local = if packed & 0x80 != 0 {
                    let n = 3usize << ((packed & 7) + 1);
                    Some(r.bytes(n).ok_or(ImageError::Malformed)?)
                } else {
                    None
                };
                let min_code = r.u8().ok_or(ImageError::Malformed)?;
                return Ok(Frame {
                    left,
                    top,
                    width,
                    height,
                    interlaced: packed & 0x40 != 0,
                    local,
                    transparent,
                    min_code,
                });
            }
            // Trailer before any image, or garbage.
            _ => return Err(ImageError::Malformed),
        }
    }
    Err(ImageError::Malformed)
}

/// Canvas size and the frame's placement on it.
fn layout(h: &Header<'_>, f: &Frame<'_>) -> (u32, u32, u32, u32) {
    let (sw, sh) = (u32::from(h.width), u32::from(h.height));
    let (fw, fh) = (u32::from(f.width), u32::from(f.height));
    if fw > sw || fh > sh {
        (fw.max(1), fh.max(1), 0, 0)
    } else {
        (sw, sh, u32::from(f.left), u32::from(f.top))
    }
}

/// Counts image descriptors after the first one (bounded); errors end the count.
fn count_frames(r: &mut Reader<'_>) -> u32 {
    let mut frames = 1u32;
    // Skip the first frame's image data.
    if r.skip_sub_blocks().is_none() {
        return frames;
    }
    for _ in 0..MAX_BLOCKS {
        match r.u8() {
            Some(0x21) => {
                if r.u8().is_none() || r.skip_sub_blocks().is_none() {
                    break;
                }
            }
            Some(0x2C) => {
                let Some(d) = r.bytes(9) else { break };
                if d[8] & 0x80 != 0 && r.bytes(3usize << ((d[8] & 7) + 1)).is_none() {
                    break;
                }
                if r.u8().is_none() || r.skip_sub_blocks().is_none() {
                    break;
                }
                frames = frames.saturating_add(1);
            }
            _ => break,
        }
    }
    frames
}

/// `(width, height, frames)` of the canvas decode would produce.
pub(crate) fn probe(bytes: &[u8]) -> Result<(u32, u32, u32), ImageError> {
    let mut r = Reader {
        data: bytes,
        pos: 0,
    };
    let h = header(&mut r)?;
    let f = first_frame(&mut r)?;
    let (w, hgt, _, _) = layout(&h, &f);
    Ok((w, hgt, count_frames(&mut r)))
}

/// Bit reader over the image data sub-blocks (LSB first).
struct Bits<'a> {
    r: Reader<'a>,
    /// Bytes left in the current sub-block.
    left: usize,
    done: bool,
    acc: u32,
    nbits: u32,
}

impl Bits<'_> {
    fn byte(&mut self) -> Option<u8> {
        if self.done {
            return None;
        }
        if self.left == 0 {
            let n = usize::from(self.r.u8()?);
            if n == 0 {
                self.done = true;
                return None;
            }
            self.left = n;
        }
        self.left -= 1;
        self.r.u8()
    }

    fn code(&mut self, width: u32) -> Option<u16> {
        while self.nbits < width {
            let b = self.byte()?;
            self.acc |= u32::from(b) << self.nbits;
            self.nbits += 8;
        }
        let c = (self.acc & ((1 << width) - 1)) as u16;
        self.acc >>= width;
        self.nbits -= width;
        Some(c)
    }
}

/// Decodes up to `out.len()` colour indices. Returns how many were written.
fn lzw(bits: &mut Bits<'_>, min_code: u8, out: &mut [u8]) -> usize {
    let min = u32::from(min_code);
    let clear = 1u16 << min;
    let end = clear + 1;
    let mut prefix = vec![0u16; TABLE];
    let mut suffix = vec![0u8; TABLE];
    // First byte of each code's string (for the KwKwK case).
    let mut first = vec![0u8; TABLE];
    for c in 0..usize::from(clear) {
        suffix[c] = c as u8;
        first[c] = c as u8;
    }
    let mut stack: Vec<u8> = Vec::with_capacity(TABLE);
    let mut width = min + 1;
    let mut next = end + 1;
    let mut prev: Option<u16> = None;
    let mut n = 0usize;
    while n < out.len() {
        let Some(code) = bits.code(width) else { break };
        if code == clear {
            width = min + 1;
            next = end + 1;
            prev = None;
            continue;
        }
        if code == end {
            break;
        }
        let Some(p) = prev else {
            // First code after a clear: a literal.
            if code >= clear {
                break;
            }
            out[n] = code as u8;
            n += 1;
            prev = Some(code);
            continue;
        };
        // Expand `code` (or `prev + first(prev)` for the KwKwK case) onto the stack, last byte
        // first.
        stack.clear();
        let mut c = if code < next {
            code
        } else if code == next && usize::from(next) < TABLE {
            stack.push(first[usize::from(p)]);
            p
        } else {
            // A code that is not yet defined.
            return n;
        };
        // Codes and prefixes are < 4096, so the table lookups are in bounds; each prefix is a
        // smaller code, so the walk ends.
        while c > end {
            stack.push(suffix[usize::from(c)]);
            c = prefix[usize::from(c)];
            if stack.len() >= TABLE {
                return n;
            }
        }
        if c >= clear {
            // `clear` or `end` inside a chain: corrupt.
            return n;
        }
        stack.push(c as u8);
        let lead = c as u8;
        for &b in stack.iter().rev() {
            if n >= out.len() {
                break;
            }
            out[n] = b;
            n += 1;
        }
        if usize::from(next) < TABLE {
            prefix[usize::from(next)] = p;
            suffix[usize::from(next)] = lead;
            first[usize::from(next)] = first[usize::from(p)];
            next += 1;
            if u32::from(next) == 1 << width && width < 12 {
                width += 1;
            }
        }
        prev = Some(code);
    }
    n
}

/// The canvas row of de-interlaced row `i` of a `h`-row frame.
fn interlaced_row(i: usize, h: usize) -> usize {
    let p1 = h.div_ceil(8);
    let p2 = (h + 3) / 8; // rows 4, 12, ...
    let p3 = (h + 1) / 4; // rows 2, 6, ...
    if i < p1 {
        i * 8
    } else if i < p1 + p2 {
        (i - p1) * 8 + 4
    } else if i < p1 + p2 + p3 {
        (i - p1 - p2) * 4 + 2
    } else {
        (i - p1 - p2 - p3) * 2 + 1
    }
}

/// The first frame composed on the canvas, premultiplied RGBA8.
pub(crate) fn decode(bytes: &[u8], limits: &Limits) -> Result<Bitmap, ImageError> {
    let mut r = Reader {
        data: bytes,
        pos: 0,
    };
    let h = header(&mut r)?;
    let f = first_frame(&mut r)?;
    let (cw, ch, ox, oy) = layout(&h, &f);
    limits.check(cw, ch)?;
    let palette = f.local.or(h.global).ok_or(ImageError::Malformed)?;
    if !(1..=11).contains(&f.min_code) {
        return Err(ImageError::Malformed);
    }
    let (fw, fh) = (usize::from(f.width), usize::from(f.height));
    let mut rgba = alloc_pixels(cw, ch, 4, limits)?;
    if fw == 0 || fh == 0 {
        // An empty first frame: a transparent canvas.
        return Ok(Bitmap {
            width: cw,
            height: ch,
            rgba,
        });
    }
    // Frame pixels ≤ canvas pixels (the frame is never larger than the canvas), so this
    // buffer is within the limits already checked.
    let mut indices = vec![0u8; fw * fh];
    let mut bits = Bits {
        r,
        left: 0,
        done: false,
        acc: 0,
        nbits: 0,
    };
    let n = lzw(&mut bits, f.min_code, &mut indices);
    if n == 0 {
        return Err(ImageError::Malformed);
    }
    let (cw, ox, oy) = (cw as usize, ox as usize, oy as usize);
    let ch_us = ch as usize;
    for (i, row) in indices.chunks_exact(fw).enumerate() {
        // Rows past the decoded count stay transparent.
        if i * fw >= n {
            break;
        }
        let fy = if f.interlaced {
            interlaced_row(i, fh)
        } else {
            i
        };
        let y = oy + fy;
        if y >= ch_us {
            continue;
        }
        let decoded = (n - i * fw).min(fw);
        for (fx, &idx) in row.iter().take(decoded).enumerate() {
            let x = ox + fx;
            if x >= cw {
                break;
            }
            if f.transparent == Some(idx) {
                continue;
            }
            let p = usize::from(idx) * 3;
            let Some(c) = palette.get(p..p + 3) else {
                continue;
            };
            let d = (y * cw + x) * 4;
            if let Some(dst) = rgba.get_mut(d..d + 4) {
                dst.copy_from_slice(&[c[0], c[1], c[2], 255]);
            }
        }
    }
    Ok(Bitmap {
        width: cw as u32,
        height: ch,
        rgba,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A minimal LZW encoder (clear at start, no table resets, ends with the end code) to build
    /// test GIFs. Emits a clear code and restarts when the table is full unless `defer`.
    pub(crate) fn lzw_encode(min_code: u8, data: &[u8], defer: bool) -> Vec<u8> {
        let clear = 1u32 << min_code;
        let end = clear + 1;
        let mut width = u32::from(min_code) + 1;
        let mut next = end + 1;
        let mut dict: std::collections::HashMap<(u32, u8), u32> = Default::default();
        let mut out = Vec::new();
        let (mut acc, mut nbits) = (0u64, 0u32);
        let mut emit = |code: u32, width: u32, out: &mut Vec<u8>| {
            acc |= u64::from(code) << nbits;
            nbits += width;
            while nbits >= 8 {
                out.push(acc as u8);
                acc >>= 8;
                nbits -= 8;
            }
        };
        emit(clear, width, &mut out);
        let mut cur: Option<u32> = None;
        for &b in data {
            let Some(c) = cur else {
                cur = Some(u32::from(b));
                continue;
            };
            if let Some(&code) = dict.get(&(c, b)) {
                cur = Some(code);
                continue;
            }
            emit(c, width, &mut out);
            if next < 4096 {
                dict.insert((c, b), next);
                next += 1;
                if next > (1 << width) && width < 12 {
                    width += 1;
                }
            } else if !defer {
                emit(clear, width, &mut out);
                dict.clear();
                width = u32::from(min_code) + 1;
                next = end + 1;
            }
            cur = Some(u32::from(b));
        }
        if let Some(c) = cur {
            emit(c, width, &mut out);
            // The decoder adds an entry for this code too, which may widen codes.
            if next < 4096 {
                next += 1;
                if next > (1 << width) && width < 12 {
                    width += 1;
                }
            }
        }
        emit(end, width, &mut out);
        if nbits > 0 {
            out.push(acc as u8);
        }
        out
    }

    /// Wraps LZW data in sub-blocks.
    pub(crate) fn sub_blocks(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for chunk in data.chunks(255) {
            out.push(chunk.len() as u8);
            out.extend_from_slice(chunk);
        }
        out.push(0);
        out
    }

    pub(crate) struct Gif<'a> {
        pub screen: (u16, u16),
        pub frame: (u16, u16, u16, u16),
        pub palette: &'a [[u8; 3]],
        pub local: bool,
        pub interlaced: bool,
        pub transparent: Option<u8>,
        pub min_code: u8,
        pub indices: &'a [u8],
        pub defer: bool,
    }

    pub(crate) fn build(g: &Gif<'_>) -> Vec<u8> {
        let size_bits = |n: usize| -> u8 {
            let mut b = 0u8;
            while (2usize << b) < n {
                b += 1;
            }
            b
        };
        let table = |pal: &[[u8; 3]]| -> Vec<u8> {
            let bits = size_bits(pal.len());
            let mut t: Vec<u8> = pal.iter().flatten().copied().collect();
            t.resize(3 << (bits + 1), 0);
            t
        };
        let mut f = b"GIF89a".to_vec();
        f.extend_from_slice(&g.screen.0.to_le_bytes());
        f.extend_from_slice(&g.screen.1.to_le_bytes());
        if g.local {
            f.extend_from_slice(&[0, 0, 0]);
        } else {
            f.extend_from_slice(&[0x80 | size_bits(g.palette.len()), 0, 0]);
            f.extend_from_slice(&table(g.palette));
        }
        if let Some(t) = g.transparent {
            f.extend_from_slice(&[0x21, 0xF9, 4, 1, 0, 0, t, 0]);
        }
        // An unrelated application extension.
        f.extend_from_slice(&[0x21, 0xFF, 3, b'a', b'b', b'c', 1, 9, 0]);
        f.push(0x2C);
        for v in [g.frame.0, g.frame.1, g.frame.2, g.frame.3] {
            f.extend_from_slice(&v.to_le_bytes());
        }
        let mut packed = if g.interlaced { 0x40 } else { 0 };
        if g.local {
            packed |= 0x80 | size_bits(g.palette.len());
        }
        f.push(packed);
        if g.local {
            f.extend_from_slice(&table(g.palette));
        }
        f.push(g.min_code);
        f.extend_from_slice(&sub_blocks(&lzw_encode(g.min_code, g.indices, g.defer)));
        f.push(0x3B);
        f
    }

    fn colors(b: &Bitmap) -> Vec<[u8; 4]> {
        b.rgba
            .chunks_exact(4)
            .map(|p| [p[0], p[1], p[2], p[3]])
            .collect()
    }

    const PAL: [[u8; 3]; 4] = [[0, 0, 0], [255, 0, 0], [0, 255, 0], [0, 0, 255]];

    fn simple(indices: &[u8], w: u16, h: u16) -> Gif<'_> {
        Gif {
            screen: (w, h),
            frame: (0, 0, w, h),
            palette: &PAL,
            local: false,
            interlaced: false,
            transparent: None,
            min_code: 2,
            indices,
            defer: false,
        }
    }

    #[test]
    fn decodes_simple_frame() {
        let idx = [0, 1, 2, 3, 3, 2, 1, 0];
        let gif = build(&simple(&idx, 4, 2));
        assert_eq!(probe(&gif), Ok((4, 2, 1)));
        let b = decode(&gif, &Limits::default()).unwrap();
        assert_eq!((b.width, b.height), (4, 2));
        let want: Vec<[u8; 4]> = idx
            .iter()
            .map(|&i| {
                let c = PAL[i as usize];
                [c[0], c[1], c[2], 255]
            })
            .collect();
        assert_eq!(colors(&b), want);
    }

    #[test]
    fn long_runs_kwkwk_and_table_growth() {
        // Long runs exercise KwKwK; a pseudo-random tail fills the table past 4096 entries, with
        // clears (normal) and without (deferred clear).
        let mut idx = vec![1u8; 3000];
        let mut s = 12345u32;
        for _ in 0..60_000 {
            s = s.wrapping_mul(1_103_515_245).wrapping_add(12345);
            idx.push(((s >> 16) & 3) as u8);
        }
        let (w, h) = (300u16, (idx.len() / 300) as u16);
        idx.truncate(usize::from(w) * usize::from(h));
        for defer in [false, true] {
            let g = Gif {
                defer,
                ..simple(&idx, w, h)
            };
            let b = decode(&build(&g), &Limits::default()).unwrap();
            let got: Vec<u8> = colors(&b)
                .iter()
                .map(|c| PAL.iter().position(|p| p[..] == c[..3]).unwrap() as u8)
                .collect();
            assert_eq!(got, idx, "defer {defer}");
        }
    }

    #[test]
    fn interlace_transparency_offset_and_local_table() {
        // 2×10 frame, interlaced, at (1, 2) on a 4×13 screen; index 0 transparent.
        let (fw, fh) = (2u16, 10u16);
        // Row r (in display order) has index (r % 3) + 1, except row 5 which is transparent.
        let row_index = |r: usize| if r == 5 { 0u8 } else { (r % 3) as u8 + 1 };
        // Encode rows in interlaced order.
        let mut order = Vec::new();
        for i in 0..usize::from(fh) {
            order.push(interlaced_row(i, usize::from(fh)));
        }
        let mut sorted = order.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..10).collect::<Vec<_>>());
        let idx: Vec<u8> = order
            .iter()
            .flat_map(|&r| std::iter::repeat_n(row_index(r), usize::from(fw)))
            .collect();
        let g = Gif {
            screen: (4, 13),
            frame: (1, 2, fw, fh),
            palette: &PAL,
            local: true,
            interlaced: true,
            transparent: Some(0),
            min_code: 2,
            indices: &idx,
            defer: false,
        };
        let b = decode(&build(&g), &Limits::default()).unwrap();
        assert_eq!((b.width, b.height), (4, 13));
        let px = colors(&b);
        for y in 0..13usize {
            for x in 0..4usize {
                let p = px[y * 4 + x];
                let inside = (1..3).contains(&x) && (2..12).contains(&y);
                if !inside || row_index(y - 2) == 0 {
                    assert_eq!(p, [0, 0, 0, 0], "({x},{y})");
                } else {
                    let c = PAL[usize::from(row_index(y - 2))];
                    assert_eq!(p, [c[0], c[1], c[2], 255], "({x},{y})");
                }
            }
        }
    }

    #[test]
    fn frame_larger_than_screen_grows_canvas() {
        let idx = [1u8; 6];
        let g = Gif {
            screen: (2, 2),
            frame: (5, 5, 3, 2),
            ..simple(&idx, 3, 2)
        };
        let gif = build(&g);
        assert_eq!(probe(&gif), Ok((3, 2, 1)));
        let b = decode(&gif, &Limits::default()).unwrap();
        assert_eq!((b.width, b.height), (3, 2));
        assert!(colors(&b).iter().all(|c| *c == [255, 0, 0, 255]));
    }

    #[test]
    fn truncated_keeps_decoded_rows_and_never_panics() {
        let idx: Vec<u8> = (0..400u32).map(|i| (i % 4) as u8).collect();
        let gif = build(&simple(&idx, 20, 20));
        let full = decode(&gif, &Limits::default()).unwrap();
        for n in 0..gif.len() {
            let _ = probe(&gif[..n]);
            if let Ok(b) = decode(&gif[..n], &Limits::default()) {
                assert_eq!((b.width, b.height), (20, 20));
                assert_eq!(b.rgba.len(), full.rgba.len());
            }
        }
    }

    #[test]
    fn errors() {
        let idx = [1u8; 4];
        let mut g = simple(&idx, 2, 2);
        // No colour table.
        g.local = false;
        let mut bytes = build(&g);
        bytes[10] &= 0x7F; // clear the global table flag; the table bytes become garbage
        assert!(decode(&bytes, &Limits::default()).is_err());
        // Bad minimum code size.
        let g = Gif {
            min_code: 12,
            ..simple(&idx, 2, 2)
        };
        assert_eq!(
            decode(&build(&g), &Limits::default()),
            Err(ImageError::Malformed)
        );
        // Trailer before any image.
        assert_eq!(
            decode(
                b"GIF89a\x01\x00\x01\x00\x00\x00\x00\x3B",
                &Limits::default()
            ),
            Err(ImageError::Malformed)
        );
    }

    #[test]
    fn caps_checked_before_allocation() {
        // A 65535 × 65535 screen with a tiny frame: refused from the header.
        let idx = [1u8; 4];
        let g = Gif {
            screen: (65_535, 65_535),
            frame: (0, 0, 2, 2),
            ..simple(&idx, 2, 2)
        };
        let gif = build(&g);
        assert_eq!(probe(&gif), Ok((65_535, 65_535, 1)));
        assert_eq!(decode(&gif, &Limits::default()), Err(ImageError::TooLarge));
        let small = Limits {
            max_side: 64,
            ..Limits::default()
        };
        let g = Gif {
            screen: (65, 2),
            ..simple(&idx, 2, 2)
        };
        assert_eq!(decode(&build(&g), &small), Err(ImageError::TooLarge));
    }

    #[test]
    fn interlaced_rows_cover_frame() {
        for h in 1..40usize {
            let mut rows: Vec<usize> = (0..h).map(|i| interlaced_row(i, h)).collect();
            rows.sort_unstable();
            assert_eq!(rows, (0..h).collect::<Vec<_>>(), "h={h}");
        }
    }

    #[test]
    fn counts_frames() {
        let idx = [1u8; 4];
        let mut gif = build(&simple(&idx, 2, 2));
        gif.pop(); // trailer
        // Append a second frame.
        gif.push(0x2C);
        gif.extend_from_slice(&[0, 0, 0, 0, 2, 0, 2, 0, 0, 2]);
        gif.extend_from_slice(&sub_blocks(&lzw_encode(2, &idx, false)));
        gif.push(0x3B);
        assert_eq!(probe(&gif), Ok((2, 2, 2)));
    }
}
