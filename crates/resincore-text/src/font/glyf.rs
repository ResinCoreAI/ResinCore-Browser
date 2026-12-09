//! `loca` + `glyf`: glyph bounding boxes and quadratic outlines.
//!
//! Composite glyphs are expanded with an explicit stack (no recursion), bounded by
//! `FontLimits::max_composite_depth`, [`MAX_OUTLINE_COMPONENTS`] and [`MAX_OUTLINE_POINTS`].

use super::read::Bytes;
use super::{
    Font, FontError, GlyphBox, MAX_OUTLINE_COMPONENTS, MAX_OUTLINE_POINTS, OutlineBuilder,
};

/// Byte range `[start, end)` of `glyph` inside `glyf`, from `loca`.
pub(crate) fn loca_range(loca: Bytes<'_>, long: bool, glyph: u16) -> Option<(usize, usize)> {
    let g = glyph as usize;
    if long {
        Some((loca.u32(g * 4)? as usize, loca.u32(g * 4 + 4)? as usize))
    } else {
        Some((
            loca.u16(g * 2)? as usize * 2,
            loca.u16(g * 2 + 2)? as usize * 2,
        ))
    }
}

/// The glyph's record in `glyf`: `Ok(None)` for an empty glyph.
pub(crate) fn glyph_data(font: &Font, glyph: u16) -> Result<Option<Bytes<'_>>, FontError> {
    if glyph >= font.num_glyphs {
        return Err(FontError::GlyphOutOfRange);
    }
    let loca = font
        .table(font.tables.loca)
        .ok_or(FontError::Malformed("loca"))?;
    let glyf = font
        .table(font.tables.glyf)
        .ok_or(FontError::Malformed("glyf"))?;
    let (start, end) =
        loca_range(loca, font.long_loca, glyph).ok_or(FontError::Malformed("loca"))?;
    if start == end {
        return Ok(None);
    }
    if end < start || end - start < 10 {
        return Err(FontError::Malformed("loca order"));
    }
    glyf.range(start, end - start)
        .map(Some)
        .ok_or(FontError::Malformed("glyf range"))
}

/// Appends the component glyph ids of composite glyph `glyph` (nothing for a simple or empty
/// glyph), in file order, at most [`MAX_OUTLINE_COMPONENTS`].
pub(crate) fn components(font: &Font, glyph: u16, out: &mut Vec<u16>) -> Result<(), FontError> {
    let Some(g) = glyph_data(font, glyph)? else {
        return Ok(());
    };
    if g.i16(0).ok_or(FontError::Malformed("glyf header"))? >= 0 {
        return Ok(());
    }
    let mut at = 10usize;
    for _ in 0..MAX_OUTLINE_COMPONENTS {
        let flags = g.u16(at).ok_or(FontError::Malformed("composite"))?;
        out.push(g.u16(at + 2).ok_or(FontError::Malformed("composite"))?);
        at += 4;
        at += if flags & 0x0001 != 0 { 4 } else { 2 };
        if flags & 0x0008 != 0 {
            at += 2;
        } else if flags & 0x0040 != 0 {
            at += 4;
        } else if flags & 0x0080 != 0 {
            at += 8;
        }
        if flags & 0x0020 == 0 {
            return Ok(());
        }
    }
    Err(FontError::Limit("outline components"))
}

pub(crate) fn bbox(font: &Font, glyph: u16) -> Option<GlyphBox> {
    let g = glyph_data(font, glyph).ok()??;
    Some(GlyphBox {
        x_min: g.i16(2)?,
        y_min: g.i16(4)?,
        x_max: g.i16(6)?,
        y_max: g.i16(8)?,
    })
}

/// Affine transform `x' = a x + c y + e`, `y' = b x + d y + f`.
#[derive(Clone, Copy, Debug)]
struct Xf {
    a: f32,
    b: f32,
    c: f32,
    d: f32,
    e: f32,
    f: f32,
}

impl Xf {
    const IDENTITY: Xf = Xf {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };

    fn apply(&self, x: f32, y: f32) -> (f32, f32) {
        let px = self.a * x;
        let py = self.b * x;
        (px + self.c * y + self.e, py + self.d * y + self.f)
    }

    /// `self ∘ child`: apply `child` first, then `self`.
    fn then_parent(child: &Xf, parent: &Xf) -> Xf {
        let (e, f) = parent.apply(child.e, child.f);
        Xf {
            a: parent.a * child.a + parent.c * child.b,
            b: parent.b * child.a + parent.d * child.b,
            c: parent.a * child.c + parent.c * child.d,
            d: parent.b * child.c + parent.d * child.d,
            e,
            f,
        }
    }
}

struct Pending {
    glyph: u16,
    xf: Xf,
    depth: u32,
}

#[derive(Clone, Copy)]
struct Pt {
    x: i32,
    y: i32,
    on: bool,
}

fn f2dot14(v: i16) -> f32 {
    f32::from(v) / 16384.0
}

pub(crate) fn outline(
    font: &Font,
    glyph: u16,
    out: &mut dyn OutlineBuilder,
) -> Result<(), FontError> {
    let max_depth = font.limits().max_composite_depth;
    let mut stack = vec![Pending {
        glyph,
        xf: Xf::IDENTITY,
        depth: 0,
    }];
    let mut components = 0usize;
    let mut points_total = 0usize;
    let mut pts: Vec<Pt> = Vec::new();
    let mut children: Vec<Pending> = Vec::new();
    while let Some(item) = stack.pop() {
        let Some(g) = glyph_data(font, item.glyph)? else {
            continue;
        };
        let contours = g.i16(0).ok_or(FontError::Malformed("glyf header"))?;
        if contours >= 0 {
            decode_simple(g, contours as usize, &mut pts, &mut points_total)?;
            emit(g, contours as usize, &pts, &item.xf, out)?;
            continue;
        }
        // Composite.
        children.clear();
        let mut at = 10usize;
        loop {
            components += 1;
            if components > MAX_OUTLINE_COMPONENTS {
                return Err(FontError::Limit("outline components"));
            }
            let flags = g.u16(at).ok_or(FontError::Malformed("composite"))?;
            let child = g.u16(at + 2).ok_or(FontError::Malformed("composite"))?;
            at += 4;
            let (dx, dy);
            if flags & 0x0001 != 0 {
                dx = g.i16(at).ok_or(FontError::Malformed("composite"))?;
                dy = g.i16(at + 2).ok_or(FontError::Malformed("composite"))?;
                at += 4;
            } else {
                dx = i16::from(g.i8(at).ok_or(FontError::Malformed("composite"))?);
                dy = i16::from(g.i8(at + 1).ok_or(FontError::Malformed("composite"))?);
                at += 2;
            }
            let mut xf = Xf::IDENTITY;
            let rd = |o: usize| {
                g.i16(o)
                    .map(f2dot14)
                    .ok_or(FontError::Malformed("composite"))
            };
            if flags & 0x0008 != 0 {
                let s = rd(at)?;
                xf.a = s;
                xf.d = s;
                at += 2;
            } else if flags & 0x0040 != 0 {
                xf.a = rd(at)?;
                xf.d = rd(at + 2)?;
                at += 4;
            } else if flags & 0x0080 != 0 {
                xf.a = rd(at)?;
                xf.b = rd(at + 2)?;
                xf.c = rd(at + 4)?;
                xf.d = rd(at + 6)?;
                at += 8;
            }
            // ARGS_ARE_XY_VALUES; point-matching anchors are not supported (offset 0).
            if flags & 0x0002 != 0 {
                xf.e = f32::from(dx);
                xf.f = f32::from(dy);
                // SCALED_COMPONENT_OFFSET (Apple convention).
                if flags & 0x0800 != 0 && flags & 0x1000 == 0 {
                    let (sx, sy) = (xf.a * xf.e + xf.c * xf.f, xf.b * xf.e + xf.d * xf.f);
                    xf.e = sx;
                    xf.f = sy;
                }
            }
            if item.depth + 1 > max_depth {
                return Err(FontError::Limit("composite depth"));
            }
            children.push(Pending {
                glyph: child,
                xf: Xf::then_parent(&xf, &item.xf),
                depth: item.depth + 1,
            });
            if flags & 0x0020 == 0 {
                break;
            }
        }
        // Draw components in file order: push in reverse.
        while let Some(c) = children.pop() {
            stack.push(c);
        }
    }
    Ok(())
}

fn decode_simple(
    g: Bytes<'_>,
    contours: usize,
    pts: &mut Vec<Pt>,
    points_total: &mut usize,
) -> Result<(), FontError> {
    pts.clear();
    if contours == 0 {
        return Ok(());
    }
    let last_end = g
        .u16(10 + (contours - 1) * 2)
        .ok_or(FontError::Malformed("glyf endPts"))? as usize;
    let n = last_end + 1;
    *points_total += n;
    if *points_total > MAX_OUTLINE_POINTS {
        return Err(FontError::Limit("outline points"));
    }
    let ins_at = 10 + contours * 2;
    let ins_len = g.u16(ins_at).ok_or(FontError::Malformed("glyf"))? as usize;
    let mut at = ins_at + 2 + ins_len;
    // Flags.
    let mut flags: Vec<u8> = Vec::with_capacity(n);
    while flags.len() < n {
        let f = g.u8(at).ok_or(FontError::Malformed("glyf flags"))?;
        at += 1;
        flags.push(f);
        if f & 0x08 != 0 {
            let r = g.u8(at).ok_or(FontError::Malformed("glyf flags"))?;
            at += 1;
            for _ in 0..r {
                if flags.len() >= n {
                    break;
                }
                flags.push(f);
            }
        }
    }
    // X then Y coordinates.
    let mut xs: Vec<i32> = Vec::with_capacity(n);
    let mut v = 0i32;
    for &f in &flags {
        if f & 0x02 != 0 {
            let d = i32::from(g.u8(at).ok_or(FontError::Malformed("glyf x"))?);
            at += 1;
            v += if f & 0x10 != 0 { d } else { -d };
        } else if f & 0x10 == 0 {
            v += i32::from(g.i16(at).ok_or(FontError::Malformed("glyf x"))?);
            at += 2;
        }
        xs.push(v);
    }
    let mut v = 0i32;
    for (i, &f) in flags.iter().enumerate() {
        if f & 0x04 != 0 {
            let d = i32::from(g.u8(at).ok_or(FontError::Malformed("glyf y"))?);
            at += 1;
            v += if f & 0x20 != 0 { d } else { -d };
        } else if f & 0x20 == 0 {
            v += i32::from(g.i16(at).ok_or(FontError::Malformed("glyf y"))?);
            at += 2;
        }
        pts.push(Pt {
            x: xs.get(i).copied().unwrap_or(0),
            y: v,
            on: f & 0x01 != 0,
        });
    }
    Ok(())
}

fn emit(
    g: Bytes<'_>,
    contours: usize,
    pts: &[Pt],
    xf: &Xf,
    out: &mut dyn OutlineBuilder,
) -> Result<(), FontError> {
    let mut start = 0usize;
    for c in 0..contours {
        let end = g
            .u16(10 + c * 2)
            .ok_or(FontError::Malformed("glyf endPts"))? as usize;
        if end < start {
            return Err(FontError::Malformed("glyf endPts order"));
        }
        let contour = pts
            .get(start..=end)
            .ok_or(FontError::Malformed("glyf endPts"))?;
        emit_contour(contour, xf, out);
        start = end + 1;
    }
    Ok(())
}

fn emit_contour(c: &[Pt], xf: &Xf, out: &mut dyn OutlineBuilder) {
    let n = c.len();
    if n == 0 {
        return;
    }
    let p = |pt: Pt| xf.apply(pt.x as f32, pt.y as f32);
    let mid = |a: Pt, b: Pt| xf.apply((a.x + b.x) as f32 * 0.5, (a.y + b.y) as f32 * 0.5);
    let first_on = c.iter().position(|q| q.on);
    let (start_pt, order_start): ((f32, f32), usize) = match first_on {
        Some(s) => (p(c[s]), s + 1),
        None => (mid(c[n - 1], c[0]), 0),
    };
    out.move_to(start_pt.0, start_pt.1);
    let count = if first_on.is_some() { n - 1 } else { n };
    let mut ctrl: Option<Pt> = None;
    for k in 0..count {
        let q = c[(order_start + k) % n];
        if q.on {
            let (x, y) = p(q);
            match ctrl.take() {
                Some(cp) => {
                    let (cx, cy) = p(cp);
                    out.quad_to(cx, cy, x, y);
                }
                None => out.line_to(x, y),
            }
        } else {
            if let Some(cp) = ctrl {
                let (cx, cy) = p(cp);
                let (mx, my) = mid(cp, q);
                out.quad_to(cx, cy, mx, my);
            }
            ctrl = Some(q);
        }
    }
    if let Some(cp) = ctrl {
        let (cx, cy) = p(cp);
        out.quad_to(cx, cy, start_pt.0, start_pt.1);
    }
    out.close();
}
