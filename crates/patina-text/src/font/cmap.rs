//! `cmap`: character to glyph mapping, formats 4 and 12.

use super::read::Bytes;

/// The chosen subtable: absolute offset in the file, format, and whether it is a Windows Symbol
/// map (codes U+F020–U+F0FF stand for Latin-1 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Subtable {
    pub(crate) off: u32,
    pub(crate) format: u16,
    pub(crate) symbol: bool,
}

/// Most encoding records scanned.
const MAX_RECORDS: usize = 256;

/// Picks the best Unicode subtable: full-repertoire format 12 first, then BMP format 4.
pub(crate) fn choose(cmap: Bytes<'_>, cmap_off: usize) -> Option<Subtable> {
    let n = (cmap.u16(2)? as usize).min(MAX_RECORDS);
    let mut best: Option<(u8, Subtable)> = None;
    for i in 0..n {
        let at = 4 + i * 8;
        let (Some(pid), Some(eid), Some(off)) = (cmap.u16(at), cmap.u16(at + 2), cmap.u32(at + 4))
        else {
            break;
        };
        let Some(format) = cmap.u16(off as usize) else {
            continue;
        };
        let rank = match (pid, eid, format) {
            (3, 10, 12) => 0,
            (0, 4 | 6, 12) => 1,
            (3, 1, 4) => 2,
            (0, 3, 4) => 3,
            (0, 0..=2, 4) => 4,
            (3, 0, 4) => 5,
            _ => continue,
        };
        let sub = Subtable {
            off: (cmap_off as u32).checked_add(off)?,
            format,
            symbol: pid == 3 && eid == 0,
        };
        if best.is_none_or(|(r, _)| rank < r) {
            best = Some((rank, sub));
        }
    }
    best.map(|(_, s)| s)
}

/// Glyph id for `cp`, `None` if unmapped or the subtable is broken.
pub(crate) fn lookup(data: Bytes<'_>, sub: Subtable, cp: u32) -> Option<u16> {
    let t = data.from(sub.off as usize)?;
    let g = match sub.format {
        4 => format4(t, cp),
        12 => format12(t, cp),
        _ => None,
    };
    if g.unwrap_or(0) == 0 && sub.symbol && (0x20..=0xFF).contains(&cp) {
        return format4(t, 0xF000 + cp);
    }
    g
}

fn format4(t: Bytes<'_>, cp: u32) -> Option<u16> {
    if cp > 0xFFFF {
        return None;
    }
    // The 16-bit `length` field overflows in large real fonts, so reads are bounded by the file
    // instead of by `length`.
    let seg_x2 = t.u16(6)? as usize;
    let segs = seg_x2 / 2;
    if segs == 0 || !t.fits(14, 4 * segs, 2) {
        return None;
    }
    let ends = 14;
    let starts = 16 + seg_x2;
    let deltas = starts + seg_x2;
    let ranges = deltas + seg_x2;
    // First segment whose end >= cp.
    let (mut lo, mut hi) = (0usize, segs);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if u32::from(t.u16(ends + mid * 2)?) < cp {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    if lo >= segs {
        return None;
    }
    let start = u32::from(t.u16(starts + lo * 2)?);
    if cp < start {
        return None;
    }
    let delta = t.u16(deltas + lo * 2)?;
    let range_at = ranges + lo * 2;
    let range = t.u16(range_at)? as usize;
    if range == 0 {
        return Some((cp as u16).wrapping_add(delta));
    }
    let at = range_at
        .checked_add(range)?
        .checked_add(2 * (cp - start) as usize)?;
    let g = t.u16(at)?;
    if g == 0 {
        return Some(0);
    }
    Some(g.wrapping_add(delta))
}

fn format12(t: Bytes<'_>, cp: u32) -> Option<u16> {
    let n = t.u32(12)? as usize;
    if !t.fits(16, n, 12) {
        return None;
    }
    let (mut lo, mut hi) = (0usize, n);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let at = 16 + mid * 12;
        let start = t.u32(at)?;
        let end = t.u32(at + 4)?;
        if cp < start {
            hi = mid;
        } else if cp > end {
            lo = mid + 1;
        } else {
            let g = t.u32(at + 8)?.checked_add(cp - start)?;
            return u16::try_from(g).ok();
        }
    }
    None
}

/// Calls `f` for every mapped (code point, glyph) of the subtable, up to `max` pairs. Used by
/// validation and coverage probing.
pub(crate) fn for_each(data: Bytes<'_>, sub: Subtable, max: usize, mut f: impl FnMut(u32, u16)) {
    let Some(t) = data.from(sub.off as usize) else {
        return;
    };
    let mut seen = 0usize;
    match sub.format {
        4 => {
            let Some(seg_x2) = t.u16(6) else { return };
            let segs = seg_x2 as usize / 2;
            for s in 0..segs {
                let (Some(end), Some(start)) =
                    (t.u16(14 + s * 2), t.u16(16 + seg_x2 as usize + s * 2))
                else {
                    return;
                };
                if start > end {
                    continue;
                }
                for cp in u32::from(start)..=u32::from(end) {
                    if seen >= max {
                        return;
                    }
                    seen += 1;
                    if let Some(g) = format4(t, cp) {
                        if g != 0 {
                            f(cp, g);
                        }
                    }
                }
            }
        }
        12 => {
            let Some(n) = t.u32(12) else { return };
            for i in 0..n as usize {
                let at = 16 + i * 12;
                let (Some(start), Some(end), Some(g0)) = (t.u32(at), t.u32(at + 4), t.u32(at + 8))
                else {
                    return;
                };
                if start > end || end > 0x10FFFF {
                    continue;
                }
                for cp in start..=end {
                    if seen >= max {
                        return;
                    }
                    seen += 1;
                    if let Some(g) = g0
                        .checked_add(cp - start)
                        .and_then(|g| u16::try_from(g).ok())
                    {
                        f(cp, g);
                    }
                }
            }
        }
        _ => {}
    }
}
