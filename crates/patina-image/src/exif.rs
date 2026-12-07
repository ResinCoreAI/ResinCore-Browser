//! JPEG EXIF orientation (design §7: `image-orientation: from-image`): find the first
//! `APP1 "Exif"` segment before the scan data, read tag 0x0112 of IFD0, and transform the
//! decoded pixels. Bounded: at most [`MAX_SEGMENTS`] markers and [`MAX_IFD_ENTRIES`] entries
//! are read; anything malformed means "no orientation".

use crate::Bitmap;

/// Markers read before giving up on finding EXIF.
const MAX_SEGMENTS: usize = 64;
/// IFD0 entries read.
const MAX_IFD_ENTRIES: usize = 512;
/// The orientation tag.
const TAG_ORIENTATION: u16 = 0x0112;

/// One of the eight EXIF orientations. The value is the tag value (1 = as stored).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Orientation(u8);

impl Orientation {
    /// As stored.
    pub(crate) const NORMAL: Orientation = Orientation(1);

    /// From a tag value; values outside 1–8 mean as stored.
    pub(crate) fn from_tag(v: u16) -> Orientation {
        match v {
            1..=8 => Orientation(v as u8),
            _ => Orientation::NORMAL,
        }
    }

    /// The displayed image is the stored one with width and height exchanged (5–8).
    pub(crate) fn swaps_axes(self) -> bool {
        self.0 >= 5
    }
}

/// The orientation of a JPEG file, [`Orientation::NORMAL`] if absent or unreadable.
pub(crate) fn jpeg_orientation(bytes: &[u8]) -> Orientation {
    find_exif(bytes)
        .and_then(tiff_orientation)
        .map_or(Orientation::NORMAL, Orientation::from_tag)
}

/// The TIFF payload of the first `APP1` segment that starts with `Exif\0\0`.
fn find_exif(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.get(..2)? != [0xFF, 0xD8] {
        return None;
    }
    let mut pos = 2usize;
    for _ in 0..MAX_SEGMENTS {
        // Skip fill bytes before a marker.
        while bytes.get(pos) == Some(&0xFF) && bytes.get(pos + 1) == Some(&0xFF) {
            pos += 1;
        }
        if bytes.get(pos) != Some(&0xFF) {
            return None;
        }
        let marker = *bytes.get(pos + 1)?;
        pos += 2;
        match marker {
            // Start of scan, end of image: no EXIF before the image data.
            0xDA | 0xD9 => return None,
            // Markers without a length.
            0x01 | 0xD0..=0xD7 => continue,
            _ => {}
        }
        let len = usize::from(u16::from_be_bytes([*bytes.get(pos)?, *bytes.get(pos + 1)?]));
        if len < 2 {
            return None;
        }
        let payload = bytes.get(pos + 2..pos + len)?;
        if marker == 0xE1 && payload.starts_with(b"Exif\0\0") {
            return payload.get(6..);
        }
        pos += len;
    }
    None
}

/// Tag 0x0112 of IFD0 of a TIFF structure.
fn tiff_orientation(tiff: &[u8]) -> Option<u16> {
    let le = match tiff.get(..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let u16_at = |at: usize| -> Option<u16> {
        let b = [*tiff.get(at)?, *tiff.get(at.checked_add(1)?)?];
        Some(if le {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    };
    let u32_at = |at: usize| -> Option<u32> {
        let s = tiff.get(at..at.checked_add(4)?)?;
        let b = [s[0], s[1], s[2], s[3]];
        Some(if le {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        })
    };
    if u16_at(2)? != 42 {
        return None;
    }
    let ifd = usize::try_from(u32_at(4)?).ok()?;
    let count = usize::from(u16_at(ifd)?).min(MAX_IFD_ENTRIES);
    for i in 0..count {
        let entry = ifd.checked_add(2)?.checked_add(i.checked_mul(12)?)?;
        let tag = u16_at(entry)?;
        if tag == TAG_ORIENTATION {
            // Type SHORT (3), count 1: the value sits in the first two bytes of the field.
            let ty = u16_at(entry + 2)?;
            let n = u32_at(entry + 4)?;
            if ty != 3 || n != 1 {
                return None;
            }
            return u16_at(entry + 8);
        }
    }
    None
}

/// The bitmap as displayed under orientation `o`. Pure pixel moves (no resampling).
pub(crate) fn apply(o: Orientation, b: Bitmap) -> Bitmap {
    if o == Orientation::NORMAL {
        return b;
    }
    let (sw, sh) = (b.width as usize, b.height as usize);
    if b.rgba.len() != sw * sh * 4 {
        return b;
    }
    let (dw, dh) = if o.swaps_axes() { (sh, sw) } else { (sw, sh) };
    let mut out = vec![0u8; b.rgba.len()];
    for dy in 0..dh {
        for dx in 0..dw {
            // Source pixel shown at (dx, dy).
            let (sx, sy) = match o.0 {
                2 => (sw - 1 - dx, dy),
                3 => (sw - 1 - dx, sh - 1 - dy),
                4 => (dx, sh - 1 - dy),
                5 => (dy, dx),
                6 => (dy, sh - 1 - dx),
                7 => (sw - 1 - dy, sh - 1 - dx),
                8 => (sw - 1 - dy, dx),
                _ => (dx, dy),
            };
            let s = (sy * sw + sx) * 4;
            let d = (dy * dw + dx) * 4;
            if let (Some(src), Some(dst)) = (b.rgba.get(s..s + 4), out.get_mut(d..d + 4)) {
                dst.copy_from_slice(src);
            }
        }
    }
    Bitmap {
        width: dw as u32,
        height: dh as u32,
        rgba: out,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 3×2 bitmap whose pixel (x, y) has red = 10 * y + x.
    fn sample() -> Bitmap {
        let mut rgba = Vec::new();
        for y in 0..2u8 {
            for x in 0..3u8 {
                rgba.extend_from_slice(&[10 * y + x, 0, 0, 255]);
            }
        }
        Bitmap {
            width: 3,
            height: 2,
            rgba,
        }
    }

    fn reds(b: &Bitmap) -> Vec<u8> {
        b.rgba.chunks_exact(4).map(|p| p[0]).collect()
    }

    #[test]
    fn eight_orientations() {
        // Stored:      0  1  2
        //             10 11 12
        let cases: [(u16, (u32, u32), [u8; 6]); 8] = [
            (1, (3, 2), [0, 1, 2, 10, 11, 12]),
            (2, (3, 2), [2, 1, 0, 12, 11, 10]),
            (3, (3, 2), [12, 11, 10, 2, 1, 0]),
            (4, (3, 2), [10, 11, 12, 0, 1, 2]),
            (5, (2, 3), [0, 10, 1, 11, 2, 12]),
            // 6 = rotate 90° clockwise.
            (6, (2, 3), [10, 0, 11, 1, 12, 2]),
            (7, (2, 3), [12, 2, 11, 1, 10, 0]),
            // 8 = rotate 90° counter-clockwise.
            (8, (2, 3), [2, 12, 1, 11, 0, 10]),
        ];
        for (tag, size, want) in cases {
            let out = apply(Orientation::from_tag(tag), sample());
            assert_eq!((out.width, out.height), size, "orientation {tag}");
            assert_eq!(reds(&out), want, "orientation {tag}");
        }
    }

    fn app1(orientation: u16, le: bool) -> Vec<u8> {
        let w16 = |v: u16| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let w32 = |v: u32| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let mut tiff = Vec::new();
        tiff.extend_from_slice(if le { b"II" } else { b"MM" });
        tiff.extend_from_slice(&w16(42));
        tiff.extend_from_slice(&w32(8));
        tiff.extend_from_slice(&w16(2));
        // An unrelated entry first (ImageWidth, LONG).
        tiff.extend_from_slice(&w16(0x0100));
        tiff.extend_from_slice(&w16(4));
        tiff.extend_from_slice(&w32(1));
        tiff.extend_from_slice(&w32(640));
        tiff.extend_from_slice(&w16(TAG_ORIENTATION));
        tiff.extend_from_slice(&w16(3));
        tiff.extend_from_slice(&w32(1));
        tiff.extend_from_slice(&w16(orientation));
        tiff.extend_from_slice(&[0, 0]);
        tiff.extend_from_slice(&w32(0));
        let mut seg = vec![0xFF, 0xE1];
        let len = (2 + 6 + tiff.len()) as u16;
        seg.extend_from_slice(&len.to_be_bytes());
        seg.extend_from_slice(b"Exif\0\0");
        seg.extend_from_slice(&tiff);
        seg
    }

    #[test]
    fn finds_orientation_both_byte_orders() {
        for le in [true, false] {
            for o in 1..=8u16 {
                let mut jpeg = vec![0xFF, 0xD8];
                // A JFIF APP0 first.
                jpeg.extend_from_slice(&[0xFF, 0xE0, 0, 4, 0, 0]);
                jpeg.extend_from_slice(&app1(o, le));
                jpeg.extend_from_slice(&[0xFF, 0xDA, 0, 2]);
                assert_eq!(jpeg_orientation(&jpeg), Orientation(o as u8));
            }
        }
    }

    #[test]
    fn malformed_means_normal() {
        assert_eq!(jpeg_orientation(b""), Orientation::NORMAL);
        assert_eq!(jpeg_orientation(&[0xFF, 0xD8]), Orientation::NORMAL);
        let mut j = vec![0xFF, 0xD8];
        j.extend_from_slice(&app1(6, true));
        // Every truncation either finds 6 or nothing; never panics.
        for n in 0..j.len() {
            let o = jpeg_orientation(&j[..n]);
            assert_eq!(o, Orientation::NORMAL);
        }
        assert_eq!(jpeg_orientation(&j), Orientation(6));
        // Out of range values and wrong types are ignored.
        let mut j9 = vec![0xFF, 0xD8];
        j9.extend_from_slice(&app1(9, true));
        assert_eq!(jpeg_orientation(&j9), Orientation::NORMAL);
        // Huge IFD offsets do not overflow.
        let tiff = [b'I', b'I', 42, 0, 0xFF, 0xFF, 0xFF, 0xFF];
        assert_eq!(tiff_orientation(&tiff), None);
        // EXIF after the scan is not read.
        let mut late = vec![0xFF, 0xD8, 0xFF, 0xDA, 0, 2];
        late.extend_from_slice(&app1(6, true));
        assert_eq!(jpeg_orientation(&late), Orientation::NORMAL);
    }
}
