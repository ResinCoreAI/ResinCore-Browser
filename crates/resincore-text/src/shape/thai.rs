//! Thai-specific shaping steps (ARCHITECTURE §10.2).
//!
//! - [`preprocess`]: SARA AM decomposition and NIKHAHIT reordering (all fonts).
//! - [`pua_substitute`]: for fonts without Thai `GSUB`, the Windows convention of Private Use
//!   Area alternates (U+F700–U+F71A): lowered / left-shifted marks and descender-less consonants.
//! - [`bbox_position`]: for fonts without Thai `GPOS` marks (and without PUA alternates), marks
//!   are placed from glyph bounding boxes so that they never overlap each other or the ascender
//!   of a tall consonant.

use super::buffer::GlyphInfo;
use crate::font::{Font, OutlineBuilder};

const SARA_AM: u32 = 0x0E33;
const NIKHAHIT: u32 = 0x0E4D;
const SARA_AA: u32 = 0x0E32;

/// Thai combining marks: MAI HAN-AKAT, upper/lower vowels, PHINTHU, MAITAIKHU, tone marks,
/// THANTHAKHAT, NIKHAHIT, YAMAKKAN.
pub(crate) fn is_thai_mark(cp: u32) -> bool {
    matches!(cp, 0x0E31 | 0x0E34..=0x0E3A | 0x0E47..=0x0E4E)
}

fn is_above_mark(cp: u32) -> bool {
    matches!(cp, 0x0E31 | 0x0E34..=0x0E37 | 0x0E47..=0x0E4E)
}

fn is_below_mark(cp: u32) -> bool {
    matches!(cp, 0x0E38..=0x0E3A)
}

fn is_tone(cp: u32) -> bool {
    matches!(cp, 0x0E48..=0x0E4C)
}

/// `ำ` → NIKHAHIT + SARA AA, with NIKHAHIT moved before the above-base marks that precede it in
/// the same cluster (`น้ำ` = น ◌ํ ◌้ า). All parts keep the cluster value of the SARA AM's
/// cluster, so clusters stay non-decreasing.
pub(crate) fn preprocess(buf: &mut Vec<GlyphInfo>) {
    if !buf.iter().any(|g| g.cp == SARA_AM) {
        return;
    }
    let mut out: Vec<GlyphInfo> = Vec::with_capacity(buf.len() + 8);
    for g in buf.iter() {
        if g.cp != SARA_AM {
            out.push(*g);
            continue;
        }
        // Find where NIKHAHIT goes: before the run of above-base marks at the end of `out`
        // that belongs to the same cluster.
        let mut at = out.len();
        while at > 0 {
            match out.get(at - 1) {
                Some(p) if is_above_mark(p.cp) && p.cluster == g.cluster => at -= 1,
                _ => break,
            }
        }
        out.insert(at, GlyphInfo { cp: NIKHAHIT, ..*g });
        out.push(GlyphInfo { cp: SARA_AA, ..*g });
    }
    *buf = out;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cons {
    /// Normal consonant.
    Nc,
    /// Ascender consonant (ป ฝ ฟ ฬ): marks above shift left.
    Ac,
    /// Removable descender (ญ ฐ): the descender goes when a vowel is below.
    Rc,
    /// Strict descender (ฎ ฏ): vowels below shift down.
    Dc,
    /// Not a consonant.
    Not,
}

fn consonant(cp: u32) -> Cons {
    match cp {
        0x0E1B | 0x0E1D | 0x0E1F | 0x0E2C => Cons::Ac,
        0x0E0D | 0x0E10 => Cons::Rc,
        0x0E0E | 0x0E0F => Cons::Dc,
        0x0E01..=0x0E2E => Cons::Nc,
        _ => Cons::Not,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    None,
    /// Shift down.
    Sd,
    /// Shift left.
    Sl,
    /// Shift down and left.
    Sdl,
    /// Remove the base's descender.
    Rd,
}

/// Windows PUA alternate for `cp` under `action`.
fn pua(cp: u32, action: Action) -> Option<u32> {
    let table: &[(u32, u32)] = match action {
        Action::Sd => &[
            (0x0E48, 0xF70A),
            (0x0E49, 0xF70B),
            (0x0E4A, 0xF70C),
            (0x0E4B, 0xF70D),
            (0x0E4C, 0xF70E),
            (0x0E38, 0xF718),
            (0x0E39, 0xF719),
            (0x0E3A, 0xF71A),
        ],
        Action::Sdl => &[
            (0x0E48, 0xF705),
            (0x0E49, 0xF706),
            (0x0E4A, 0xF707),
            (0x0E4B, 0xF708),
            (0x0E4C, 0xF709),
        ],
        Action::Sl => &[
            (0x0E48, 0xF713),
            (0x0E49, 0xF714),
            (0x0E4A, 0xF715),
            (0x0E4B, 0xF716),
            (0x0E4C, 0xF717),
            (0x0E31, 0xF710),
            (0x0E34, 0xF701),
            (0x0E35, 0xF702),
            (0x0E36, 0xF703),
            (0x0E37, 0xF704),
            (0x0E47, 0xF712),
            (0x0E4D, 0xF711),
        ],
        Action::Rd => &[(0x0E0D, 0xF70F), (0x0E10, 0xF700)],
        Action::None => &[],
    };
    table.iter().find(|(c, _)| *c == cp).map(|(_, p)| *p)
}

/// Above-base placement state of the current cluster.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Above {
    /// Normal consonant, nothing above yet.
    Start,
    /// Ascender consonant, nothing above yet.
    Tall,
    /// Ascender consonant with one mark above.
    TallUsed,
    /// Nothing more to adjust.
    Done,
}

/// Below-base placement state.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Below {
    NoDescender,
    Removable,
    Strict,
}

/// Substitutes PUA alternates when the font has them. Returns true if the font maps any of
/// U+F700–U+F71A (then the PUA glyphs carry the placement and no bbox fallback runs).
pub(crate) fn pua_substitute(buf: &mut [GlyphInfo], font: &Font) -> bool {
    if !(0xF700..=0xF71A).any(|cp| font.glyph_index_u32(cp).is_some()) {
        return false;
    }
    let mut above = Above::Done;
    let mut below = Below::Strict;
    let mut base: Option<usize> = None;
    for i in 0..buf.len() {
        let Some(cp) = buf.get(i).map(|g| g.cp) else {
            break;
        };
        let kind = if is_above_mark(cp) && !is_tone(cp) {
            0
        } else if is_below_mark(cp) {
            1
        } else if is_tone(cp) {
            2
        } else {
            let c = consonant(cp);
            above = match c {
                Cons::Ac => Above::Tall,
                Cons::Not => Above::Done,
                _ => Above::Start,
            };
            below = match c {
                Cons::Nc | Cons::Ac => Below::NoDescender,
                Cons::Rc => Below::Removable,
                Cons::Dc | Cons::Not => Below::Strict,
            };
            base = Some(i);
            continue;
        };
        let (a_action, a_next) = match (above, kind) {
            (Above::Start, 0) => (Action::None, Above::Done),
            (Above::Start, 2) => (Action::Sd, Above::Done),
            (Above::Tall, 0) => (Action::Sl, Above::TallUsed),
            (Above::Tall, 2) => (Action::Sdl, Above::TallUsed),
            (Above::TallUsed, 0) => (Action::None, Above::Done),
            (Above::TallUsed, 2) => (Action::Sl, Above::Done),
            (s, _) => (Action::None, s),
        };
        let (b_action, b_next) = match (below, kind) {
            (Below::NoDescender, 1) => (Action::None, Below::Strict),
            (Below::Removable, 1) => (Action::Rd, Below::Strict),
            (Below::Strict, 1) => (Action::Sd, Below::Strict),
            (s, _) => (Action::None, s),
        };
        above = a_next;
        below = b_next;
        let action = if a_action != Action::None {
            a_action
        } else {
            b_action
        };
        let target = if action == Action::Rd { base } else { Some(i) };
        let Some(t) = target else { continue };
        let Some(tcp) = buf.get(t).map(|g| g.cp) else {
            continue;
        };
        if let Some(g) = pua(tcp, action).and_then(|p| font.glyph_index_u32(p)) {
            if let Some(info) = buf.get_mut(t) {
                info.glyph = g;
            }
        }
    }
    true
}

/// Collects outline points (on-curve and control points; their hull contains the outline).
struct Points(Vec<(f32, f32)>);

impl OutlineBuilder for Points {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.push((x, y));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.push((x, y));
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.0.push((x1, y1));
        self.0.push((x, y));
    }
    fn close(&mut self) {}
}

/// Geometry of a base glyph that has an ascender above the normal consonant height.
struct Tall {
    /// Left edge of the part above the consonant height.
    stem_left: i32,
    /// Top of the part at or below the consonant height.
    body_top: i32,
}

fn tall_geometry(font: &Font, glyph: u16, ref_top: i32, tol: i32) -> Option<Tall> {
    let mut pts = Points(Vec::new());
    font.glyph_outline(glyph, &mut pts).ok()?;
    let limit = (ref_top + tol) as f32;
    let stem_left = pts
        .0
        .iter()
        .filter(|p| p.1 > limit)
        .map(|p| p.0)
        .fold(f32::INFINITY, f32::min);
    if !stem_left.is_finite() {
        return None;
    }
    let body_top = pts
        .0
        .iter()
        .filter(|p| p.1 <= limit)
        .map(|p| p.1)
        .fold(f32::NEG_INFINITY, f32::max);
    Some(Tall {
        stem_left: stem_left.floor() as i32,
        body_top: if body_top.is_finite() {
            body_top.ceil() as i32
        } else {
            ref_top
        },
    })
}

/// Places Thai marks from bounding boxes (font units, offsets relative to each mark's pen).
///
/// - Horizontal: zero-width marks keep their designed x; spacing marks are right-aligned to the
///   base. Over a tall consonant (ascender above the height of `ก`), marks above move left of
///   the ascender.
/// - Above: the first mark sits `gap` above the base (a tone mark with no vowel is lowered or
///   raised to exactly that height); every further mark sits at least `gap` above the previous.
/// - Below: marks go at least `gap` under the base's lowest point (under the descender of
///   `ญ ฐ ฎ ฏ`), each further one under the previous.
///
/// So marks of a cluster are vertically disjoint and never overlap.
pub(crate) fn bbox_position(buf: &mut [GlyphInfo], font: &Font) {
    let upem = i32::from(font.units_per_em());
    let gap = (upem / 50).max(1);
    let tol = (upem / 25).max(1);
    let ref_top = font
        .glyph_index('\u{0E01}')
        .and_then(|g| font.glyph_bbox(g))
        .map(|b| i32::from(b.y_max))
        .unwrap_or(font.metrics().x_height);
    let mut i = 0usize;
    while i < buf.len() {
        let Some(&base) = buf.get(i) else { break };
        if is_thai_mark(base.cp) {
            i += 1;
            continue;
        }
        let bb = font.glyph_bbox(base.glyph);
        let (bx_max, by_min, by_max) = bb
            .map(|b| (i32::from(b.x_max), i32::from(b.y_min), i32::from(b.y_max)))
            .unwrap_or((0, 0, ref_top));
        let tall = if by_max > ref_top + tol {
            tall_geometry(font, base.glyph, ref_top, tol)
        } else {
            None
        };
        // Marks get zero advance here, so every mark's pen is the base's pen + its advance.
        let between = i64::from(base.x_adv);
        let mut ceiling: Option<i32> = None;
        let mut floor: Option<i32> = None;
        let mut j = i + 1;
        while let Some(&m) = buf.get(j) {
            if !is_thai_mark(m.cp) {
                break;
            }
            let rel = between.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
            if let Some(mb) = font.glyph_bbox(m.glyph) {
                let (mx_max, my_min, my_max) = (
                    i32::from(mb.x_max),
                    i32::from(mb.y_min),
                    i32::from(mb.y_max),
                );
                let mut dx = if font.advance_width(m.glyph) != 0 {
                    bx_max - rel - mx_max
                } else {
                    0
                };
                let mut dy = 0;
                if is_above_mark(m.cp) {
                    let mut c = ceiling.unwrap_or(by_max);
                    if let Some(t) = &tall {
                        let stem = t.stem_left - rel;
                        if mx_max + dx > stem - gap {
                            dx = stem - gap - mx_max;
                        }
                        if ceiling.is_none() {
                            c = t.body_top;
                        }
                    }
                    dy = if ceiling.is_none() && is_tone(m.cp) {
                        c + gap - my_min
                    } else {
                        (c + gap - my_min).max(0)
                    };
                    ceiling = Some(my_max + dy);
                } else if is_below_mark(m.cp) {
                    let f = floor.unwrap_or(by_min.min(0));
                    dy = (f - gap - my_max).min(0);
                    floor = Some(my_min + dy);
                }
                if let Some(g) = buf.get_mut(j) {
                    g.x_off = dx;
                    g.y_off = dy;
                    g.attach = 0;
                }
            }
            if let Some(g) = buf.get_mut(j) {
                g.x_adv = 0;
            }
            j += 1;
        }
        i = j.max(i + 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn infos(s: &str) -> Vec<GlyphInfo> {
        let l = crate::font::FontLimits::default();
        let f = Font::parse_static(crate::font::embedded_thai_font(), 0, &l).unwrap();
        super::super::buffer::from_text(s, &f)
    }

    #[test]
    fn sara_am_decomposes_with_nikhahit_before_tone() {
        let mut b = infos("น้ำ");
        preprocess(&mut b);
        let cps: Vec<u32> = b.iter().map(|g| g.cp).collect();
        assert_eq!(cps, vec![0x0E19, 0x0E4D, 0x0E49, 0x0E32]);
        assert!(b.iter().all(|g| g.cluster == 0));
    }

    #[test]
    fn sara_am_alone_and_after_base() {
        let mut b = infos("ำ");
        preprocess(&mut b);
        assert_eq!(
            b.iter().map(|g| g.cp).collect::<Vec<_>>(),
            vec![NIKHAHIT, SARA_AA]
        );
        let mut b = infos("กำนำ");
        preprocess(&mut b);
        let cl: Vec<u32> = b.iter().map(|g| g.cluster).collect();
        assert_eq!(cl, vec![0, 0, 0, 6, 6, 6]);
    }
}
