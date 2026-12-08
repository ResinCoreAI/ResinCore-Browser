//! CFF fonts (Adobe TN 5176) with Type 2 charstrings (TN 5177): `FontFile3` of subtype
//! `Type1C` / `CIDFontType0C` / `OpenType` (bare CFF). Name-keyed and CID-keyed fonts;
//! outlines only (hints are skipped).
//!
//! Limits: subroutine nesting 10, argument stack 48, 65,536 operators per glyph; every
//! offset is bounds-checked, so hostile input yields an empty glyph, never a panic.

use std::collections::HashMap;

use resincore_vector::geom::Seg;

use crate::cff_strings::STANDARD_STRINGS;

const MAX_SUBR_DEPTH: u32 = 10;
const MAX_STACK: usize = 48;
const MAX_OPS: u32 = 65_536;

/// An accent built with `seac`: adx, ady, base char code, accent char code.
type Seac = (f64, f64, u8, u8);

/// A parsed CFF font.
#[derive(Clone, Debug)]
pub struct Cff {
    data: Vec<u8>,
    charstrings: Vec<(usize, usize)>,
    gsubrs: Vec<(usize, usize)>,
    /// Local subroutines per font dict (one entry for name-keyed fonts).
    lsubrs: Vec<Vec<(usize, usize)>>,
    /// Font dict per glyph (CID-keyed), empty for name-keyed.
    fd_select: Vec<u8>,
    /// Glyph index → SID (name-keyed) or CID (CID-keyed).
    charset: Vec<u16>,
    strings: Vec<(usize, usize)>,
    /// Whether the font is CID-keyed.
    pub cid: bool,
    /// `FontMatrix` (glyph space → text space).
    pub matrix: [f64; 6],
    /// Built-in encoding: code → glyph.
    pub encoding: [u16; 256],
}

fn u16_at(d: &[u8], i: usize) -> Option<usize> {
    Some(usize::from(u16::from_be_bytes([
        *d.get(i)?,
        *d.get(i + 1)?,
    ])))
}

fn offset(d: &[u8], i: usize, size: usize) -> Option<usize> {
    let b = d.get(i..i.checked_add(size)?)?;
    Some(b.iter().fold(0usize, |a, &x| a << 8 | usize::from(x)))
}

/// An INDEX at `pos`: the item ranges and the end of the INDEX.
fn index(d: &[u8], pos: usize) -> Option<(Vec<(usize, usize)>, usize)> {
    let count = u16_at(d, pos)?;
    if count == 0 {
        return Some((Vec::new(), pos + 2));
    }
    let size = usize::from(*d.get(pos + 2)?);
    if !(1..=4).contains(&size) {
        return None;
    }
    let offs = pos + 3;
    let base = offs + (count + 1) * size - 1;
    let mut out = Vec::with_capacity(count);
    let mut prev = offset(d, offs, size)?;
    for i in 1..=count {
        let o = offset(d, offs + i * size, size)?;
        let (s, e) = (base.checked_add(prev)?, base.checked_add(o)?);
        if e < s || e > d.len() {
            return None;
        }
        out.push((s, e));
        prev = o;
    }
    Some((out, base + prev))
}

/// DICT operands per operator (two-byte operators are `1200 + b1`).
fn dict(d: &[u8]) -> HashMap<u16, Vec<f64>> {
    let mut out = HashMap::new();
    let mut ops: Vec<f64> = Vec::new();
    let mut i = 0;
    let at = |i: usize| i32::from(*d.get(i).unwrap_or(&0));
    while i < d.len() {
        let b0 = d[i];
        match b0 {
            0..=21 => {
                let op = if b0 == 12 {
                    i += 1;
                    1200 + at(i) as u16
                } else {
                    u16::from(b0)
                };
                i += 1;
                out.insert(op, std::mem::take(&mut ops));
                continue;
            }
            28 => {
                ops.push(f64::from((at(i + 1) << 8 | at(i + 2)) as i16));
                i += 3;
            }
            29 => {
                ops.push(f64::from(
                    at(i + 1) << 24 | at(i + 2) << 16 | at(i + 3) << 8 | at(i + 4),
                ));
                i += 5;
            }
            30 => {
                let mut s = String::new();
                i += 1;
                'real: while i < d.len() {
                    let byte = d[i];
                    i += 1;
                    for nib in [byte >> 4, byte & 15] {
                        match nib {
                            0..=9 => s.push(char::from(b'0' + nib)),
                            0xA => s.push('.'),
                            0xB => s.push('E'),
                            0xC => s.push_str("E-"),
                            0xE => s.push('-'),
                            0xF => break 'real,
                            _ => {}
                        }
                    }
                    if s.len() > 64 {
                        break;
                    }
                }
                ops.push(s.parse::<f64>().unwrap_or(0.0));
            }
            32..=246 => {
                ops.push(f64::from(i32::from(b0) - 139));
                i += 1;
            }
            247..=250 => {
                ops.push(f64::from((i32::from(b0) - 247) * 256 + at(i + 1) + 108));
                i += 2;
            }
            251..=254 => {
                ops.push(f64::from(-(i32::from(b0) - 251) * 256 - at(i + 1) - 108));
                i += 2;
            }
            _ => i += 1,
        }
        if ops.len() > MAX_STACK {
            ops.clear();
        }
    }
    out
}

fn int(d: &HashMap<u16, Vec<f64>>, op: u16) -> Option<usize> {
    let v = *d.get(&op)?.first()?;
    (v.is_finite() && (0.0..1e9).contains(&v)).then_some(v as usize)
}

fn private_subrs(data: &[u8], top: &HashMap<u16, Vec<f64>>) -> Vec<(usize, usize)> {
    let Some(p) = top.get(&18) else {
        return Vec::new();
    };
    let (Some(&size), Some(&off)) = (p.first(), p.get(1)) else {
        return Vec::new();
    };
    if !(size >= 0.0 && off >= 0.0 && size < 1e9 && off < 1e9) {
        return Vec::new();
    }
    let (size, off) = (size as usize, off as usize);
    let Some(pd) = data.get(off..off.saturating_add(size)) else {
        return Vec::new();
    };
    int(&dict(pd), 19)
        .and_then(|s| index(data, off + s))
        .map(|(v, _)| v)
        .unwrap_or_default()
}

impl Cff {
    /// Parses a CFF font (the first font of the set).
    pub fn parse(data: Vec<u8>) -> Option<Cff> {
        let d = &data;
        if d.len() < 4 || d[0] != 1 {
            return None;
        }
        let hdr = usize::from(d[2]);
        let (_names, p) = index(d, hdr)?;
        let (tops, p) = index(d, p)?;
        let (strings, p) = index(d, p)?;
        let (gsubrs, _) = index(d, p)?;
        let &(ts, te) = tops.first()?;
        let top = dict(&d[ts..te]);
        if top
            .get(&1206)
            .and_then(|v| v.first())
            .is_some_and(|&t| t != 2.0)
        {
            return None;
        }
        let (charstrings, _) = index(d, int(&top, 17)?)?;
        let n = charstrings.len();
        if n == 0 {
            return None;
        }
        let cid = top.contains_key(&1230);
        let mut matrix = [0.001, 0.0, 0.0, 0.001, 0.0, 0.0];
        if let Some(m) = top.get(&1207)
            && m.len() == 6
            && m.iter().all(|v| v.is_finite())
            && m[0] * m[3] - m[1] * m[2] != 0.0
        {
            matrix.copy_from_slice(m);
        }
        let mut charset: Vec<u16> = (0..n).map(|g| g as u16).collect();
        let cs_off = int(&top, 15).unwrap_or(0);
        if cs_off > 2 {
            let fmt = *d.get(cs_off)?;
            let mut g = 1;
            let mut i = cs_off + 1;
            match fmt {
                0 => {
                    while g < n {
                        charset[g] = u16_at(d, i)? as u16;
                        g += 1;
                        i += 2;
                    }
                }
                1 | 2 => {
                    while g < n {
                        let first = u16_at(d, i)?;
                        let left = if fmt == 1 {
                            usize::from(*d.get(i + 2)?)
                        } else {
                            u16_at(d, i + 2)?
                        };
                        i += if fmt == 1 { 3 } else { 4 };
                        for k in 0..=left {
                            if g >= n {
                                break;
                            }
                            charset[g] = (first + k).min(65535) as u16;
                            g += 1;
                        }
                    }
                }
                _ => return None,
            }
        }
        let mut lsubrs = Vec::new();
        let mut fd_select = Vec::new();
        if cid {
            if let Some((fds, _)) = int(&top, 1236).and_then(|o| index(d, o)) {
                for &(s, e) in fds.iter().take(256) {
                    lsubrs.push(private_subrs(d, &dict(&d[s..e])));
                }
            }
            if let Some(off) = int(&top, 1237) {
                fd_select = vec![0u8; n];
                match d.get(off) {
                    Some(0) => {
                        for (g, f) in fd_select.iter_mut().enumerate() {
                            *f = *d.get(off + 1 + g).unwrap_or(&0);
                        }
                    }
                    Some(3) => {
                        let nr = u16_at(d, off + 1)?;
                        for r in 0..nr {
                            let at = off + 3 + r * 3;
                            let first = u16_at(d, at)?;
                            let fd = *d.get(at + 2)?;
                            let next = u16_at(d, at + 3)?;
                            for f in fd_select.iter_mut().take(next.min(n)).skip(first) {
                                *f = fd;
                            }
                        }
                    }
                    _ => {}
                }
            }
        } else {
            lsubrs.push(private_subrs(d, &top));
        }
        let mut cff = Cff {
            charstrings,
            gsubrs,
            lsubrs,
            fd_select,
            charset,
            strings,
            cid,
            matrix,
            encoding: [0; 256],
            data: Vec::new(),
        };
        if !cid {
            cff.read_encoding(d, int(&top, 16).unwrap_or(0));
        }
        cff.data = data;
        Some(cff)
    }

    fn read_encoding(&mut self, d: &[u8], enc: usize) {
        let n = self.charstrings.len();
        if enc <= 1 {
            // Standard (Expert, rare, is treated as Standard).
            for code in 0..256usize {
                if let Some(name) = crate::encoding::standard_name(code as u8) {
                    self.encoding[code] = self.glyph_by_name_in(d, name).unwrap_or(0);
                }
            }
            return;
        }
        let Some(&fmt) = d.get(enc) else { return };
        let mut i = enc + 1;
        match fmt & 0x7F {
            0 => {
                let nc = usize::from(*d.get(i).unwrap_or(&0));
                i += 1;
                for g in 1..=nc {
                    if let Some(&c) = d.get(i)
                        && g < n
                    {
                        self.encoding[usize::from(c)] = g as u16;
                    }
                    i += 1;
                }
            }
            1 => {
                let nr = usize::from(*d.get(i).unwrap_or(&0));
                i += 1;
                let mut g = 1usize;
                for _ in 0..nr {
                    let (Some(&first), Some(&left)) = (d.get(i), d.get(i + 1)) else {
                        break;
                    };
                    i += 2;
                    for k in 0..=usize::from(left) {
                        let c = usize::from(first) + k;
                        if c < 256 && g < n {
                            self.encoding[c] = g as u16;
                        }
                        g += 1;
                    }
                }
            }
            _ => {}
        }
        if fmt & 0x80 != 0 {
            let ns = usize::from(*d.get(i).unwrap_or(&0));
            i += 1;
            for _ in 0..ns {
                let (Some(&c), Some(sid)) = (d.get(i), u16_at(d, i + 1)) else {
                    break;
                };
                i += 3;
                if let Some(g) = self.charset.iter().position(|&s| usize::from(s) == sid) {
                    self.encoding[usize::from(c)] = g as u16;
                }
            }
        }
    }

    /// Number of glyphs.
    pub fn num_glyphs(&self) -> usize {
        self.charstrings.len()
    }

    fn string_in<'a>(&'a self, d: &'a [u8], sid: usize) -> Option<&'a [u8]> {
        if sid < STANDARD_STRINGS.len() {
            return Some(STANDARD_STRINGS[sid].as_bytes());
        }
        let &(s, e) = self.strings.get(sid - STANDARD_STRINGS.len())?;
        d.get(s..e)
    }

    fn glyph_by_name_in(&self, d: &[u8], name: &str) -> Option<u16> {
        if self.cid {
            return None;
        }
        self.charset
            .iter()
            .position(|&sid| self.string_in(d, usize::from(sid)) == Some(name.as_bytes()))
            .map(|g| g as u16)
    }

    /// The glyph named `name` (name-keyed fonts).
    pub fn glyph_by_name(&self, name: &str) -> Option<u16> {
        self.glyph_by_name_in(&self.data, name)
    }

    /// The name of `glyph` (name-keyed fonts).
    #[cfg(test)]
    pub fn glyph_name(&self, glyph: u16) -> Option<&str> {
        if self.cid {
            return None;
        }
        let sid = *self.charset.get(usize::from(glyph))?;
        std::str::from_utf8(self.string_in(&self.data, usize::from(sid))?).ok()
    }

    /// The glyph for CID `cid` (CID-keyed fonts; the glyph index otherwise).
    pub fn glyph_by_cid(&self, cid: u16) -> Option<u16> {
        if !self.cid {
            return (usize::from(cid) < self.num_glyphs()).then_some(cid);
        }
        if self.charset.get(usize::from(cid)) == Some(&cid) {
            return Some(cid);
        }
        self.charset
            .iter()
            .position(|&c| c == cid)
            .map(|g| g as u16)
    }

    /// The outline of `glyph` in glyph space (y up).
    pub fn outline(&self, glyph: u16) -> Vec<Seg> {
        let (mut out, seac) = self.run_glyph(glyph);
        // `endchar` with four arguments: an accented character made of two Standard glyphs.
        if let Some((adx, ady, bchar, achar)) = seac {
            let find =
                |code: u8| crate::encoding::standard_name(code).and_then(|n| self.glyph_by_name(n));
            if let (Some(b), Some(a)) = (find(bchar), find(achar))
                && b != glyph
                && a != glyph
            {
                out = self.run_glyph(b).0;
                out.extend(self.run_glyph(a).0.into_iter().map(|s| shift(s, adx, ady)));
            }
        }
        out
    }

    fn run_glyph(&self, glyph: u16) -> (Vec<Seg>, Option<Seac>) {
        let Some(&(s, e)) = self.charstrings.get(usize::from(glyph)) else {
            return (Vec::new(), None);
        };
        let fd = self.fd_select.get(usize::from(glyph)).copied().unwrap_or(0);
        let lsubrs = self
            .lsubrs
            .get(usize::from(fd))
            .or(self.lsubrs.first())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut st = Interp {
            cff: self,
            lsubrs,
            out: Vec::new(),
            stack: Vec::new(),
            x: 0.0,
            y: 0.0,
            open: false,
            stems: 0,
            width_done: false,
            ops: 0,
            seac: None,
        };
        st.run(s, e, 0);
        if st.open {
            st.out.push(Seg::Close);
        }
        (st.out, st.seac)
    }
}

fn shift(s: Seg, dx: f64, dy: f64) -> Seg {
    let m = |p: (f64, f64)| (p.0 + dx, p.1 + dy);
    match s {
        Seg::Move(p) => Seg::Move(m(p)),
        Seg::Line(p) => Seg::Line(m(p)),
        Seg::Quad(a, p) => Seg::Quad(m(a), m(p)),
        Seg::Cubic(a, b, p) => Seg::Cubic(m(a), m(b), m(p)),
        Seg::Close => Seg::Close,
    }
}

fn bias(n: usize) -> i64 {
    if n < 1240 {
        107
    } else if n < 33900 {
        1131
    } else {
        32768
    }
}

struct Interp<'a> {
    cff: &'a Cff,
    lsubrs: &'a [(usize, usize)],
    out: Vec<Seg>,
    stack: Vec<f64>,
    x: f64,
    y: f64,
    open: bool,
    stems: usize,
    width_done: bool,
    ops: u32,
    seac: Option<(f64, f64, u8, u8)>,
}

impl Interp<'_> {
    fn move_to(&mut self, dx: f64, dy: f64) {
        if self.open {
            self.out.push(Seg::Close);
        }
        self.x += dx;
        self.y += dy;
        self.out.push(Seg::Move((self.x, self.y)));
        self.open = true;
    }

    fn line_to(&mut self, dx: f64, dy: f64) {
        self.x += dx;
        self.y += dy;
        self.out.push(Seg::Line((self.x, self.y)));
    }

    fn curve(&mut self, d: [f64; 6]) {
        let c1 = (self.x + d[0], self.y + d[1]);
        let c2 = (c1.0 + d[2], c1.1 + d[3]);
        let p = (c2.0 + d[4], c2.1 + d[5]);
        self.x = p.0;
        self.y = p.1;
        self.out.push(Seg::Cubic(c1, c2, p));
    }

    /// Drops the optional width before the first stack-clearing operator: present when the
    /// argument count has the wrong parity (`even` = the operator takes an even count).
    fn width(&mut self, even: bool) {
        if !self.width_done {
            self.width_done = true;
            let odd = self.stack.len() % 2 == 1;
            if odd == even && !self.stack.is_empty() {
                self.stack.remove(0);
            }
        }
    }

    fn push(&mut self, v: f64) {
        if self.stack.len() < MAX_STACK {
            self.stack.push(v);
        }
    }

    fn take(&mut self) -> Vec<f64> {
        std::mem::take(&mut self.stack)
    }

    /// Runs a charstring; `false` at `endchar` or on error (stop everything).
    fn run(&mut self, start: usize, end: usize, depth: u32) -> bool {
        if depth > MAX_SUBR_DEPTH {
            return false;
        }
        let cff = self.cff;
        let d = &cff.data;
        let mut i = start;
        while i < end {
            self.ops += 1;
            if self.ops > MAX_OPS {
                return false;
            }
            let b0 = d[i];
            i += 1;
            let at = |k: usize| d.get(k).copied();
            match b0 {
                32..=246 => self.push(f64::from(i32::from(b0) - 139)),
                247..=250 => {
                    let Some(b1) = at(i) else { return false };
                    i += 1;
                    self.push(f64::from((i32::from(b0) - 247) * 256 + i32::from(b1) + 108));
                }
                251..=254 => {
                    let Some(b1) = at(i) else { return false };
                    i += 1;
                    self.push(f64::from(
                        -(i32::from(b0) - 251) * 256 - i32::from(b1) - 108,
                    ));
                }
                28 => {
                    let (Some(a), Some(b)) = (at(i), at(i + 1)) else {
                        return false;
                    };
                    i += 2;
                    self.push(f64::from(i16::from_be_bytes([a, b])));
                }
                255 => {
                    let Some(b) = d.get(i..i + 4) else {
                        return false;
                    };
                    i += 4;
                    self.push(f64::from(i32::from_be_bytes([b[0], b[1], b[2], b[3]])) / 65536.0);
                }
                1 | 3 | 18 | 23 => {
                    self.width(true);
                    self.stems += self.stack.len() / 2;
                    self.stack.clear();
                }
                19 | 20 => {
                    self.width(true);
                    self.stems += self.stack.len() / 2;
                    self.stack.clear();
                    i += self.stems.div_ceil(8);
                }
                21 => {
                    self.width(true);
                    let s = self.take();
                    if s.len() >= 2 {
                        self.move_to(s[s.len() - 2], s[s.len() - 1]);
                    }
                }
                22 | 4 => {
                    self.width(false);
                    let s = self.take();
                    if let Some(&v) = s.last() {
                        if b0 == 22 {
                            self.move_to(v, 0.0);
                        } else {
                            self.move_to(0.0, v);
                        }
                    }
                }
                5 => {
                    for p in self.take().chunks_exact(2) {
                        self.line_to(p[0], p[1]);
                    }
                }
                6 | 7 => {
                    let mut horiz = b0 == 6;
                    for v in self.take() {
                        if horiz {
                            self.line_to(v, 0.0);
                        } else {
                            self.line_to(0.0, v);
                        }
                        horiz = !horiz;
                    }
                }
                8 => {
                    for c in self.take().chunks_exact(6) {
                        self.curve([c[0], c[1], c[2], c[3], c[4], c[5]]);
                    }
                }
                24 => {
                    let s = self.take();
                    if s.len() >= 8 {
                        let n = (s.len() - 2) / 6;
                        for c in s[..n * 6].chunks_exact(6) {
                            self.curve([c[0], c[1], c[2], c[3], c[4], c[5]]);
                        }
                        self.line_to(s[n * 6], s[n * 6 + 1]);
                    }
                }
                25 => {
                    let s = self.take();
                    if s.len() >= 8 {
                        let nl = (s.len() - 6) / 2;
                        for p in s[..nl * 2].chunks_exact(2) {
                            self.line_to(p[0], p[1]);
                        }
                        let c = &s[nl * 2..];
                        self.curve([c[0], c[1], c[2], c[3], c[4], c[5]]);
                    }
                }
                26 | 27 => {
                    // vvcurveto / hhcurveto
                    let s = self.take();
                    let (mut first, rest) = if s.len() % 4 == 1 {
                        (s[0], &s[1..])
                    } else {
                        (0.0, &s[..])
                    };
                    for c in rest.chunks_exact(4) {
                        if b0 == 26 {
                            self.curve([first, c[0], c[1], c[2], 0.0, c[3]]);
                        } else {
                            self.curve([c[0], first, c[1], c[2], c[3], 0.0]);
                        }
                        first = 0.0;
                    }
                }
                30 | 31 => {
                    // vhcurveto / hvcurveto
                    let s = self.take();
                    let mut horiz = b0 == 31;
                    let mut k = 0;
                    while k + 4 <= s.len() {
                        let extra = if s.len() - (k + 4) == 1 {
                            s[k + 4]
                        } else {
                            0.0
                        };
                        if horiz {
                            self.curve([s[k], 0.0, s[k + 1], s[k + 2], extra, s[k + 3]]);
                        } else {
                            self.curve([0.0, s[k], s[k + 1], s[k + 2], s[k + 3], extra]);
                        }
                        k += 4;
                        horiz = !horiz;
                    }
                }
                10 | 29 => {
                    let Some(v) = self.stack.pop() else {
                        return false;
                    };
                    let subrs: &[(usize, usize)] = if b0 == 10 { self.lsubrs } else { &cff.gsubrs };
                    let idx = v as i64 + bias(subrs.len());
                    let Some(&(s, e)) = usize::try_from(idx).ok().and_then(|k| subrs.get(k)) else {
                        return false;
                    };
                    if !self.run(s, e, depth + 1) {
                        return false;
                    }
                }
                11 => return true,
                14 => {
                    self.width(true);
                    if self.stack.len() >= 4 {
                        let s = &self.stack[self.stack.len() - 4..];
                        self.seac = Some((
                            s[0],
                            s[1],
                            s[2].clamp(0.0, 255.0) as u8,
                            s[3].clamp(0.0, 255.0) as u8,
                        ));
                    }
                    self.stack.clear();
                    return false;
                }
                12 => {
                    let Some(b1) = at(i) else { return false };
                    i += 1;
                    let s = self.take();
                    match b1 {
                        35 if s.len() >= 12 => {
                            self.curve([s[0], s[1], s[2], s[3], s[4], s[5]]);
                            self.curve([s[6], s[7], s[8], s[9], s[10], s[11]]);
                        }
                        34 if s.len() >= 7 => {
                            self.curve([s[0], 0.0, s[1], s[2], s[3], 0.0]);
                            self.curve([s[4], 0.0, s[5], -s[2], s[6], 0.0]);
                        }
                        36 if s.len() >= 9 => {
                            self.curve([s[0], s[1], s[2], s[3], s[4], 0.0]);
                            self.curve([s[5], 0.0, s[6], s[7], s[8], -(s[1] + s[3] + s[7])]);
                        }
                        37 if s.len() >= 11 => {
                            let dx = s[0] + s[2] + s[4] + s[6] + s[8];
                            let dy = s[1] + s[3] + s[5] + s[7] + s[9];
                            self.curve([s[0], s[1], s[2], s[3], s[4], s[5]]);
                            let (lx, ly) = if dx.abs() > dy.abs() {
                                (s[10], -dy)
                            } else {
                                (-dx, s[10])
                            };
                            self.curve([s[6], s[7], s[8], s[9], lx, ly]);
                        }
                        _ => {}
                    }
                }
                _ => self.stack.clear(),
            }
        }
        true
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn index(items: &[&[u8]]) -> Vec<u8> {
        let mut out = (items.len() as u16).to_be_bytes().to_vec();
        if items.is_empty() {
            return out;
        }
        out.push(2);
        let mut off = 1u16;
        out.extend_from_slice(&off.to_be_bytes());
        for it in items {
            off += it.len() as u16;
            out.extend_from_slice(&off.to_be_bytes());
        }
        for it in items {
            out.extend_from_slice(it);
        }
        out
    }

    fn num(v: i32) -> Vec<u8> {
        if (-107..=107).contains(&v) {
            vec![(v + 139) as u8]
        } else {
            let b = (v as i16).to_be_bytes();
            vec![28, b[0], b[1]]
        }
    }

    /// A name-keyed CFF with `.notdef` and one glyph "A" (a 500-unit square), Standard
    /// encoding.
    pub(crate) fn square_font() -> Vec<u8> {
        let mut a = Vec::new();
        for (args, op) in [
            (vec![0, 0], 21u8),
            (vec![500], 6),
            (vec![500], 7),
            (vec![-500], 6),
        ] {
            for v in args {
                a.extend(num(v));
            }
            a.push(op);
        }
        a.push(14);
        let header = [1u8, 0, 4, 2];
        let name = index(&[b"T"]);
        // Top DICT with fixed-size operands: `charset 15`, `CharStrings 17`.
        let top_len = 8;
        let top_index_len = 2 + 1 + 4 + top_len;
        let charset_off = header.len() + name.len() + top_index_len + 2 + 2;
        let charset = [0u8, 0, 34]; // format 0; glyph 1 = SID 34 ("A")
        let cs_off = charset_off + charset.len();
        let top = [
            28,
            (charset_off >> 8) as u8,
            charset_off as u8,
            15,
            28,
            (cs_off >> 8) as u8,
            cs_off as u8,
            17,
        ];
        let mut out = header.to_vec();
        out.extend(name);
        out.extend(index(&[&top]));
        out.extend(index(&[]));
        out.extend(index(&[]));
        assert_eq!(out.len(), charset_off);
        out.extend(charset);
        out.extend(index(&[&[14], &a]));
        out
    }

    #[test]
    fn name_keyed_glyphs() {
        let cff = Cff::parse(square_font()).unwrap();
        assert_eq!(cff.num_glyphs(), 2);
        assert_eq!(cff.glyph_by_name("A"), Some(1));
        assert_eq!(cff.glyph_name(1), Some("A"));
        assert_eq!(cff.encoding[usize::from(b'A')], 1);
        let o = cff.outline(1);
        assert_eq!(o.first(), Some(&Seg::Move((0.0, 0.0))));
        assert!(o.contains(&Seg::Line((500.0, 500.0))));
        assert_eq!(o.last(), Some(&Seg::Close));
        assert!(cff.outline(0).is_empty());
        let f = square_font();
        for n in 0..f.len() {
            if let Some(c) = Cff::parse(f[..n].to_vec()) {
                let _ = c.outline(1);
            }
        }
    }
}
