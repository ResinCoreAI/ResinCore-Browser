//! `GSUB`/`GPOS` lookup application.
//!
//! Lookups of all enabled features are applied in lookup-list order, each over the whole buffer.
//! Contextual lookups (GSUB 5/6, GPOS 7/8) apply their nested lookups through an explicit frame
//! stack of at most [`MAX_NESTING`] levels; no recursion. Every successful application spends
//! one unit of `FontLimits::max_lookup_applications`; buffer edits spend from a separate
//! element-move budget so a hostile font cannot make shaping quadratic.

use super::Feature;
use super::Script;
use super::buffer::{GlyphInfo, class_of, gdef};
use crate::font::layout::{
    CLASS_LIGATURE, CLASS_MARK, Gdef, IGNORE_BASE, IGNORE_LIGATURES, IGNORE_MARKS, LayoutTable,
    Lookup, USE_MARK_FILTERING_SET, class_def, coverage,
};
use crate::font::read::Bytes;
use crate::font::{Font, FontError, FontLimits};

/// Deepest nesting of contextual lookups.
pub(crate) const MAX_NESTING: usize = 16;
/// Most glyphs skipped (ignored by lookup flags) while looking for the next/previous glyph.
const MAX_SKIP: usize = 256;
/// Most nested lookup records read from one rule.
const MAX_RECORDS: usize = 256;
/// Most rules tried in one rule set.
const MAX_RULES: usize = 4096;
/// Most buffer elements moved by insertions and deletions in one run.
const MAX_MOVES: u64 = 64 * 1024 * 1024;

const GSUB_DEFAULT: [[u8; 4]; 7] = [
    *b"ccmp", *b"locl", *b"rlig", *b"rclt", *b"calt", *b"clig", *b"liga",
];
const GPOS_DEFAULT: [[u8; 4]; 6] = [*b"kern", *b"mark", *b"mkmk", *b"dist", *b"abvm", *b"blwm"];

pub(crate) struct Budget {
    remaining: u32,
    pub(crate) used: u32,
    pub(crate) truncated: bool,
    moves: u64,
    max_glyphs: usize,
}

impl Budget {
    pub(crate) fn new(limits: &FontLimits) -> Budget {
        Budget {
            remaining: limits.max_lookup_applications,
            used: 0,
            truncated: false,
            moves: 0,
            max_glyphs: limits.max_glyphs_per_run,
        }
    }

    fn exhausted(&mut self) -> bool {
        if self.remaining == 0 {
            self.truncated = true;
            true
        } else {
            false
        }
    }

    fn spend(&mut self) {
        self.remaining = self.remaining.saturating_sub(1);
        self.used = self.used.saturating_add(1);
    }

    /// Accounts for moving `n` elements; false (and truncated) when over budget.
    fn spend_moves(&mut self, n: usize) -> bool {
        self.moves = self.moves.saturating_add(n as u64);
        if self.moves > MAX_MOVES {
            self.truncated = true;
            false
        } else {
            true
        }
    }
}

/// Lookups to apply for one run.
pub(crate) struct Plan {
    gsub: Vec<(u16, u32)>,
    gpos: Vec<(u16, u32)>,
    pub(crate) has_thai_gsub: bool,
}

fn enabled_features(defaults: &[[u8; 4]], user: &[Feature]) -> Vec<([u8; 4], u32)> {
    let mut out: Vec<([u8; 4], u32)> = defaults.iter().map(|t| (*t, 1)).collect();
    for f in user {
        match out.iter_mut().find(|(t, _)| *t == f.tag) {
            Some(e) => e.1 = f.value,
            None => out.push((f.tag, f.value)),
        }
    }
    out.retain(|(_, v)| *v != 0);
    out
}

fn collect(
    table: Option<LayoutTable<'_>>,
    script: Script,
    feats: &[([u8; 4], u32)],
) -> Vec<(u16, u32)> {
    let Some(t) = table else { return Vec::new() };
    let Some(ls) = t.langsys(script.ot_tags()) else {
        return Vec::new();
    };
    let mut out: Vec<(u16, u32)> = Vec::new();
    let mut tmp = Vec::new();
    for (tag, value) in feats {
        tmp.clear();
        t.feature_lookups(ls, *tag, &mut tmp);
        out.extend(tmp.iter().map(|&l| (l, *value)));
    }
    out.sort_unstable();
    out.dedup_by_key(|(l, _)| *l);
    out
}

fn table(font: &Font, gpos: bool) -> Option<LayoutTable<'_>> {
    let r = if gpos {
        font.tables.gpos
    } else {
        font.tables.gsub
    };
    LayoutTable::new(font.opt_table(r)?, gpos)
}

impl Plan {
    pub(crate) fn new(font: &Font, script: Script, features: &[Feature]) -> Plan {
        let gsub_t = table(font, false);
        let gpos_t = table(font, true);
        let mut tags = Vec::new();
        if let Some(t) = gsub_t {
            t.script_tags(&mut tags);
        }
        Plan {
            gsub: collect(gsub_t, script, &enabled_features(&GSUB_DEFAULT, features)),
            gpos: collect(gpos_t, script, &enabled_features(&GPOS_DEFAULT, features)),
            has_thai_gsub: tags.contains(b"thai"),
        }
    }

    /// True if the font's `mark` feature (Thai, else default script) attaches a Thai mark.
    pub(crate) fn has_thai_gpos_marks(&self, font: &Font) -> bool {
        let Some(t) = table(font, true) else {
            return false;
        };
        let Some(ls) = t.langsys(Script::Thai.ot_tags()) else {
            return false;
        };
        let mut lookups = Vec::new();
        t.feature_lookups(ls, *b"mark", &mut lookups);
        let probes: Vec<u16> = ['\u{0E48}', '\u{0E34}', '\u{0E38}']
            .iter()
            .filter_map(|&c| font.glyph_index(c))
            .collect();
        lookups.iter().any(|&li| {
            let Some(lk) = t.lookup(li) else { return false };
            if lk.kind != 4 {
                return false;
            }
            (0..lk.subtable_count()).any(|s| {
                lk.subtable(s)
                    .and_then(|st| st.offset16(2))
                    .is_some_and(|cov| probes.iter().any(|&g| coverage(cov, g).is_some()))
            })
        })
    }
}

pub(crate) fn apply_gsub(font: &Font, plan: &Plan, buf: &mut Vec<GlyphInfo>, budget: &mut Budget) {
    let Some(t) = table(font, false) else { return };
    let mut ctx = Ctx::new(font, t, false, buf, budget);
    for &(li, value) in &plan.gsub {
        ctx.alt_value = value;
        ctx.apply_pass(li);
    }
}

pub(crate) fn apply_gpos(font: &Font, plan: &Plan, buf: &mut Vec<GlyphInfo>, budget: &mut Budget) {
    let Some(t) = table(font, true) else { return };
    let mut ctx = Ctx::new(font, t, true, buf, budget);
    for &(li, value) in &plan.gpos {
        ctx.alt_value = value;
        ctx.apply_pass(li);
    }
}

/// Applies every lookup of both tables, alone, to a buffer made of glyphs from its own coverage
/// tables. Exercises all lookup and subtable parsing for [`Font::validate`] and fuzzing.
pub(crate) fn exercise_lookups(font: &Font) -> Result<(), FontError> {
    let limits = FontLimits {
        max_lookup_applications: 2_000,
        max_glyphs_per_run: 4_096,
        ..*font.limits()
    };
    for gpos in [false, true] {
        let Some(t) = table(font, gpos) else { continue };
        let mut tags = Vec::new();
        t.script_tags(&mut tags);
        let gd = gdef(font);
        for li in 0..t.lookup_count().min(4096) {
            let Some(lk) = t.lookup(li) else { continue };
            let mut glyphs: Vec<u16> = Vec::new();
            for s in 0..lk.subtable_count().min(64) {
                if let Some(cov) = lk.subtable(s).and_then(|st| st.offset16(2)) {
                    coverage_glyphs(cov, 16, &mut glyphs);
                }
            }
            let mut buf: Vec<GlyphInfo> = glyphs
                .iter()
                .map(|&g| GlyphInfo {
                    glyph: g,
                    class: class_of(gd.as_ref(), g, 0),
                    x_adv: i32::from(font.advance_width(g)),
                    ..GlyphInfo::default()
                })
                .collect();
            let mut budget = Budget::new(&limits);
            let mut ctx = Ctx::new(font, t, gpos, &mut buf, &mut budget);
            ctx.alt_value = 1;
            ctx.apply_pass(li);
        }
    }
    Ok(())
}

/// Up to `max` glyphs listed in a coverage table.
fn coverage_glyphs(cov: Bytes<'_>, max: usize, out: &mut Vec<u16>) {
    let n = cov.u16(2).unwrap_or(0) as usize;
    let mut taken = 0;
    match cov.u16(0) {
        Some(1) => {
            for i in 0..n {
                if taken >= max {
                    return;
                }
                if let Some(g) = cov.u16(4 + i * 2) {
                    out.push(g);
                    taken += 1;
                }
            }
        }
        Some(2) => {
            for i in 0..n {
                let (Some(s), Some(e)) = (cov.u16(4 + i * 6), cov.u16(6 + i * 6)) else {
                    return;
                };
                let mut g = s;
                while g <= e && taken < max {
                    out.push(g);
                    taken += 1;
                    g = match g.checked_add(1) {
                        Some(v) => v,
                        None => break,
                    };
                }
            }
        }
        _ => {}
    }
}

#[derive(Clone, Copy)]
struct Props {
    flag: u16,
    mark_set: Option<u16>,
}

impl Props {
    fn of(lk: &Lookup<'_>) -> Props {
        Props {
            flag: lk.flag,
            mark_set: lk.mark_set,
        }
    }
}

struct Frame {
    records: Vec<(u16, u16)>,
    next: usize,
    positions: Vec<usize>,
    /// Exclusive end of the matched input.
    end: usize,
}

enum Outcome {
    Simple { next: usize },
    Context(Frame),
}

struct Ctx<'a, 'b> {
    table: LayoutTable<'a>,
    gdef: Option<Gdef<'a>>,
    is_gpos: bool,
    buf: &'b mut Vec<GlyphInfo>,
    budget: &'b mut Budget,
    alt_value: u32,
    frames: Vec<Frame>,
    next_lig_id: u16,
}

fn value_size(format: u16) -> usize {
    (format & 0xFF).count_ones() as usize * 2
}

/// (x placement, y placement, x advance) of a ValueRecord.
fn read_value(data: Bytes<'_>, at: usize, format: u16) -> Option<(i32, i32, i32)> {
    let mut o = at;
    let mut v = (0i32, 0i32, 0i32);
    if format & 0x1 != 0 {
        v.0 = i32::from(data.i16(o)?);
        o += 2;
    }
    if format & 0x2 != 0 {
        v.1 = i32::from(data.i16(o)?);
        o += 2;
    }
    if format & 0x4 != 0 {
        v.2 = i32::from(data.i16(o)?);
    }
    Some(v)
}

fn anchor(a: Bytes<'_>) -> Option<(i32, i32)> {
    match a.u16(0)? {
        1..=3 => Some((i32::from(a.i16(2)?), i32::from(a.i16(4)?))),
        _ => None,
    }
}

fn read_records(data: Bytes<'_>, at: usize, count: usize) -> Vec<(u16, u16)> {
    let mut r = Vec::with_capacity(count.min(MAX_RECORDS));
    for k in 0..count.min(MAX_RECORDS) {
        match (data.u16(at + k * 4), data.u16(at + k * 4 + 2)) {
            (Some(s), Some(l)) => r.push((s, l)),
            _ => break,
        }
    }
    r
}

/// How a context rule compares a glyph with a rule value.
#[derive(Clone, Copy)]
enum Match<'a> {
    Glyph,
    Class(Bytes<'a>),
}

impl Match<'_> {
    fn test(&self, glyph: u16, value: u16) -> bool {
        match self {
            Match::Glyph => glyph == value,
            Match::Class(cd) => class_def(*cd, glyph) == value,
        }
    }
}

impl<'a, 'b> Ctx<'a, 'b> {
    fn new(
        font: &'a Font,
        table: LayoutTable<'a>,
        is_gpos: bool,
        buf: &'b mut Vec<GlyphInfo>,
        budget: &'b mut Budget,
    ) -> Ctx<'a, 'b> {
        let max_lig = buf.iter().map(|g| g.lig_id).max().unwrap_or(0);
        Ctx {
            table,
            gdef: gdef(font),
            is_gpos,
            buf,
            budget,
            alt_value: 1,
            frames: Vec::new(),
            next_lig_id: max_lig.wrapping_add(1).max(1),
        }
    }

    fn glyph(&self, i: usize) -> Option<u16> {
        self.buf.get(i).map(|g| g.glyph)
    }

    fn skip(&self, i: usize, p: Props) -> bool {
        let Some(g) = self.buf.get(i) else {
            return true;
        };
        match g.class {
            1 => p.flag & IGNORE_BASE != 0,
            CLASS_LIGATURE => p.flag & IGNORE_LIGATURES != 0,
            CLASS_MARK => {
                if p.flag & IGNORE_MARKS != 0 {
                    return true;
                }
                let Some(gd) = self.gdef.as_ref() else {
                    return false;
                };
                if p.flag & USE_MARK_FILTERING_SET != 0 {
                    return match p.mark_set {
                        Some(set) => !gd.in_mark_set(set, g.glyph),
                        None => false,
                    };
                }
                let mat = p.flag >> 8;
                mat != 0 && gd.mark_attach_class(g.glyph) != mat
            }
            _ => false,
        }
    }

    fn next_index(&self, from: usize, p: Props) -> Option<usize> {
        let end = self.buf.len().min(from.saturating_add(MAX_SKIP));
        (from..end).find(|&k| !self.skip(k, p))
    }

    fn prev_index(&self, before: usize, p: Props) -> Option<usize> {
        let start = before.saturating_sub(MAX_SKIP);
        (start..before).rev().find(|&k| !self.skip(k, p))
    }

    // ---- passes -------------------------------------------------------------------------

    fn apply_pass(&mut self, li: u16) {
        let Some(lk) = self.table.lookup(li) else {
            return;
        };
        let props = Props::of(&lk);
        if !self.is_gpos && lk.kind == 8 {
            self.reverse_pass(&lk, props);
            return;
        }
        let mut i = 0usize;
        while i < self.buf.len() {
            if self.budget.exhausted() {
                return;
            }
            if self.skip(i, props) {
                i += 1;
                continue;
            }
            match self.apply_at(&lk, i) {
                Some(next) => i = next.max(i + 1),
                None => i += 1,
            }
        }
    }

    /// Applies `lk` at `i`, running nested lookups of contextual matches. Returns the index to
    /// continue the pass at.
    fn apply_at(&mut self, lk: &Lookup<'a>, i: usize) -> Option<usize> {
        self.frames.clear();
        match self.apply_subtables(lk, i)? {
            Outcome::Simple { next } => return Some(next),
            Outcome::Context(f) => self.frames.push(f),
        }
        loop {
            let depth = self.frames.len();
            let Some(top) = self.frames.last_mut() else {
                break;
            };
            let Some(&(seq, li)) = top.records.get(top.next) else {
                if depth == 1 {
                    break;
                }
                self.frames.pop();
                continue;
            };
            top.next += 1;
            let Some(&p) = top.positions.get(seq as usize) else {
                continue;
            };
            if p >= self.buf.len() || depth >= MAX_NESTING {
                continue;
            }
            let Some(nested) = self.table.lookup(li) else {
                continue;
            };
            if !self.is_gpos && nested.kind == 8 {
                continue;
            }
            if self.skip(p, Props::of(&nested)) {
                continue;
            }
            if self.budget.exhausted() {
                break;
            }
            if let Some(Outcome::Context(f)) = self.apply_subtables(&nested, p) {
                self.frames.push(f);
            }
        }
        let end = self.frames.first().map(|f| f.end).unwrap_or(i + 1);
        self.frames.clear();
        Some(end)
    }

    fn apply_subtables(&mut self, lk: &Lookup<'a>, i: usize) -> Option<Outcome> {
        let props = Props::of(lk);
        for s in 0..lk.subtable_count() {
            let Some(st) = lk.subtable(s) else { continue };
            let r = if self.is_gpos {
                match lk.kind {
                    1 => self.single_pos(st, i),
                    2 => self.pair_pos(st, i, props),
                    4 => self.mark_base(st, i, false),
                    5 => self.mark_base(st, i, true),
                    6 => self.mark_mark(st, i, props),
                    7 => self.context(st, i, props),
                    8 => self.chain_context(st, i, props),
                    _ => None,
                }
            } else {
                match lk.kind {
                    1 => self.single_subst(st, i),
                    2 => self.multiple_subst(st, i),
                    3 => self.alternate_subst(st, i),
                    4 => self.ligature_subst(st, i, props),
                    5 => self.context(st, i, props),
                    6 => self.chain_context(st, i, props),
                    _ => None,
                }
            };
            if r.is_some() {
                self.budget.spend();
                return r;
            }
        }
        None
    }

    // ---- buffer edits -------------------------------------------------------------------

    fn set_glyph(&mut self, i: usize, glyph: u16) {
        let has_classes = self.gdef.as_ref().is_some_and(|g| g.has_glyph_classes());
        let gd = self.gdef;
        if let Some(g) = self.buf.get_mut(i) {
            g.glyph = glyph;
            if has_classes {
                g.class = class_of(gd.as_ref(), glyph, g.cp);
            }
        }
    }

    /// Replaces glyph `i` by `glyphs` (len >= 2).
    fn replace_with(&mut self, i: usize, glyphs: &[u16]) -> bool {
        let extra = glyphs.len().saturating_sub(1);
        if self.buf.len() + extra > self.budget.max_glyphs
            || !self
                .budget
                .spend_moves(self.buf.len().saturating_sub(i) + extra)
        {
            self.budget.truncated = true;
            return false;
        }
        let Some(&tmpl) = self.buf.get(i) else {
            return false;
        };
        let gd = self.gdef;
        let has_classes = gd.as_ref().is_some_and(|g| g.has_glyph_classes());
        let new: Vec<GlyphInfo> = glyphs
            .iter()
            .map(|&g| GlyphInfo {
                glyph: g,
                class: if has_classes {
                    class_of(gd.as_ref(), g, tmpl.cp)
                } else {
                    tmpl.class
                },
                ..tmpl
            })
            .collect();
        self.buf.splice(i..=i, new);
        for f in &mut self.frames {
            for q in &mut f.positions {
                if *q > i {
                    *q += extra;
                }
            }
            if f.end > i {
                f.end += extra;
            }
        }
        true
    }

    fn remove(&mut self, r: usize, head: usize) -> bool {
        if r >= self.buf.len() || !self.budget.spend_moves(self.buf.len() - r) {
            return false;
        }
        self.buf.remove(r);
        for f in &mut self.frames {
            for q in &mut f.positions {
                if *q > r {
                    *q -= 1;
                } else if *q == r {
                    *q = head;
                }
            }
            if f.end > r {
                f.end -= 1;
            }
        }
        true
    }

    // ---- GSUB ---------------------------------------------------------------------------

    fn single_subst(&mut self, st: Bytes<'a>, i: usize) -> Option<Outcome> {
        let g = self.glyph(i)?;
        let ci = coverage(st.offset16(2)?, g)?;
        let new = match st.u16(0)? {
            1 => g.wrapping_add(st.u16(4)?),
            2 => {
                if ci >= st.u16(4)? {
                    return None;
                }
                st.u16(6 + ci as usize * 2)?
            }
            _ => return None,
        };
        self.set_glyph(i, new);
        Some(Outcome::Simple { next: i + 1 })
    }

    fn multiple_subst(&mut self, st: Bytes<'a>, i: usize) -> Option<Outcome> {
        if st.u16(0)? != 1 {
            return None;
        }
        let g = self.glyph(i)?;
        let ci = coverage(st.offset16(2)?, g)?;
        if ci >= st.u16(4)? {
            return None;
        }
        let seq = st.offset16(6 + ci as usize * 2)?;
        let n = seq.u16(0)? as usize;
        // Deletion (n = 0) is not supported; sequences are capped.
        if n == 0 || n > 64 {
            return None;
        }
        let mut glyphs = Vec::with_capacity(n);
        for k in 0..n {
            glyphs.push(seq.u16(2 + k * 2)?);
        }
        if n == 1 {
            self.set_glyph(i, *glyphs.first()?);
        } else if !self.replace_with(i, &glyphs) {
            return None;
        }
        Some(Outcome::Simple { next: i + n })
    }

    fn alternate_subst(&mut self, st: Bytes<'a>, i: usize) -> Option<Outcome> {
        if st.u16(0)? != 1 {
            return None;
        }
        let g = self.glyph(i)?;
        let ci = coverage(st.offset16(2)?, g)?;
        if ci >= st.u16(4)? {
            return None;
        }
        let set = st.offset16(6 + ci as usize * 2)?;
        let n = set.u16(0)?;
        let idx = self.alt_value.saturating_sub(1);
        if idx >= u32::from(n) {
            return None;
        }
        let new = set.u16(2 + idx as usize * 2)?;
        self.set_glyph(i, new);
        Some(Outcome::Simple { next: i + 1 })
    }

    fn ligature_subst(&mut self, st: Bytes<'a>, i: usize, props: Props) -> Option<Outcome> {
        if st.u16(0)? != 1 {
            return None;
        }
        let g = self.glyph(i)?;
        let ci = coverage(st.offset16(2)?, g)?;
        if ci >= st.u16(4)? {
            return None;
        }
        let set = st.offset16(6 + ci as usize * 2)?;
        let n = set.u16(0)? as usize;
        'lig: for k in 0..n.min(MAX_RULES) {
            let Some(lig) = set.offset16(2 + k * 2) else {
                continue;
            };
            let Some(lig_glyph) = lig.u16(0) else {
                continue;
            };
            let Some(count) = lig.u16(2) else { continue };
            let count = count as usize;
            if count == 0 || count > 64 {
                continue;
            }
            let mut positions = vec![i];
            let mut last = i;
            for c in 1..count {
                let Some(j) = self.next_index(last + 1, props) else {
                    continue 'lig;
                };
                if lig.u16(4 + (c - 1) * 2) != self.glyph(j) {
                    continue 'lig;
                }
                positions.push(j);
                last = j;
            }
            self.ligate(&positions, lig_glyph);
            return Some(Outcome::Simple { next: i + 1 });
        }
        None
    }

    fn ligate(&mut self, positions: &[usize], lig_glyph: u16) {
        let Some(&head) = positions.first() else {
            return;
        };
        let id = self.next_lig_id;
        self.next_lig_id = self.next_lig_id.wrapping_add(1).max(1);
        let count = positions.len().min(255) as u8;
        // Marks between components remember which component they follow.
        let mut comp = 1u8;
        let last = positions.last().copied().unwrap_or(head);
        for k in head + 1..last {
            if positions.contains(&k) {
                comp = comp.saturating_add(1);
            } else if let Some(g) = self.buf.get_mut(k) {
                g.lig_id = id;
                g.lig_comp = comp;
            }
        }
        self.set_glyph(head, lig_glyph);
        let has_classes = self.gdef.as_ref().is_some_and(|g| g.has_glyph_classes());
        if let Some(g) = self.buf.get_mut(head) {
            if !has_classes {
                g.class = CLASS_LIGATURE;
            }
            g.lig_id = id;
            g.lig_count = count;
            g.lig_comp = 0;
        }
        for &r in positions.iter().skip(1).rev() {
            if !self.remove(r, head) {
                break;
            }
        }
    }

    fn reverse_pass(&mut self, lk: &Lookup<'a>, props: Props) {
        let mut i = self.buf.len();
        while i > 0 {
            i -= 1;
            if self.budget.exhausted() {
                return;
            }
            if self.skip(i, props) {
                continue;
            }
            for s in 0..lk.subtable_count() {
                let Some(st) = lk.subtable(s) else { continue };
                if self.reverse_subst(st, i, props).is_some() {
                    self.budget.spend();
                    break;
                }
            }
        }
    }

    fn reverse_subst(&mut self, st: Bytes<'a>, i: usize, props: Props) -> Option<()> {
        if st.u16(0)? != 1 {
            return None;
        }
        let g = self.glyph(i)?;
        let ci = coverage(st.offset16(2)?, g)?;
        let bt = st.u16(4)? as usize;
        let mut j = i;
        for k in 0..bt {
            j = self.prev_index(j, props)?;
            coverage(st.offset16(6 + k * 2)?, self.glyph(j)?)?;
        }
        let la_at = 6 + bt * 2;
        let la = st.u16(la_at)? as usize;
        let mut j = i;
        for k in 0..la {
            j = self.next_index(j + 1, props)?;
            coverage(st.offset16(la_at + 2 + k * 2)?, self.glyph(j)?)?;
        }
        let sub_at = la_at + 2 + la * 2;
        if ci >= st.u16(sub_at)? {
            return None;
        }
        let new = st.u16(sub_at + 2 + ci as usize * 2)?;
        self.set_glyph(i, new);
        Some(())
    }

    // ---- context (shared) ---------------------------------------------------------------

    /// Matches `count` input glyphs starting at `i` (the first is already accepted); `test(k,
    /// glyph)` checks input glyph `k >= 1`.
    fn match_input(
        &self,
        i: usize,
        count: usize,
        props: Props,
        test: impl Fn(usize, u16) -> bool,
    ) -> Option<Vec<usize>> {
        if count == 0 || count > 256 {
            return None;
        }
        let mut positions = Vec::with_capacity(count);
        positions.push(i);
        let mut last = i;
        for k in 1..count {
            let j = self.next_index(last + 1, props)?;
            if !test(k, self.glyph(j)?) {
                return None;
            }
            positions.push(j);
            last = j;
        }
        Some(positions)
    }

    fn match_backtrack(
        &self,
        i: usize,
        count: usize,
        props: Props,
        test: impl Fn(usize, u16) -> bool,
    ) -> bool {
        let mut j = i;
        for k in 0..count {
            let Some(p) = self.prev_index(j, props) else {
                return false;
            };
            match self.glyph(p) {
                Some(g) if test(k, g) => j = p,
                _ => return false,
            }
        }
        true
    }

    fn match_lookahead(
        &self,
        last: usize,
        count: usize,
        props: Props,
        test: impl Fn(usize, u16) -> bool,
    ) -> bool {
        let mut j = last;
        for k in 0..count {
            let Some(p) = self.next_index(j + 1, props) else {
                return false;
            };
            match self.glyph(p) {
                Some(g) if test(k, g) => j = p,
                _ => return false,
            }
        }
        true
    }

    fn frame(positions: Vec<usize>, records: Vec<(u16, u16)>) -> Outcome {
        let end = positions.last().map(|&p| p + 1).unwrap_or(0);
        Outcome::Context(Frame {
            records,
            next: 0,
            positions,
            end,
        })
    }

    fn context(&mut self, st: Bytes<'a>, i: usize, props: Props) -> Option<Outcome> {
        let g = self.glyph(i)?;
        match st.u16(0)? {
            1 | 2 => {
                let ci = coverage(st.offset16(2)?, g)?;
                let (sets_at, m) = if st.u16(0)? == 1 {
                    (4usize, Match::Glyph)
                } else {
                    (6usize, Match::Class(st.offset16(4)?))
                };
                let key = match m {
                    Match::Glyph => ci,
                    Match::Class(cd) => class_def(cd, g),
                };
                if key >= st.u16(sets_at)? {
                    return None;
                }
                let set = st.offset16(sets_at + 2 + key as usize * 2)?;
                let n = set.u16(0)? as usize;
                for r in 0..n.min(MAX_RULES) {
                    let Some(rule) = set.offset16(2 + r * 2) else {
                        continue;
                    };
                    let (Some(gc), Some(lc)) = (rule.u16(0), rule.u16(2)) else {
                        continue;
                    };
                    let gc = gc as usize;
                    let test = |k: usize, glyph: u16| {
                        rule.u16(4 + (k - 1) * 2).is_some_and(|v| m.test(glyph, v))
                    };
                    if let Some(pos) = self.match_input(i, gc, props, test) {
                        let rec = read_records(rule, 4 + gc.saturating_sub(1) * 2, lc as usize);
                        return Some(Self::frame(pos, rec));
                    }
                }
                None
            }
            3 => {
                let gc = st.u16(2)? as usize;
                let lc = st.u16(4)? as usize;
                coverage(st.offset16(6)?, g)?;
                let test = |k: usize, glyph: u16| {
                    st.offset16(6 + k * 2)
                        .and_then(|c| coverage(c, glyph))
                        .is_some()
                };
                let pos = self.match_input(i, gc, props, test)?;
                Some(Self::frame(pos, read_records(st, 6 + gc * 2, lc)))
            }
            _ => None,
        }
    }

    fn chain_context(&mut self, st: Bytes<'a>, i: usize, props: Props) -> Option<Outcome> {
        let g = self.glyph(i)?;
        match st.u16(0)? {
            1 | 2 => {
                let ci = coverage(st.offset16(2)?, g)?;
                let format = st.u16(0)?;
                let (sets_at, bm, im, lm) = if format == 1 {
                    (4usize, Match::Glyph, Match::Glyph, Match::Glyph)
                } else {
                    (
                        10usize,
                        Match::Class(st.offset16(4).unwrap_or(Bytes(&[]))),
                        Match::Class(st.offset16(6)?),
                        Match::Class(st.offset16(8).unwrap_or(Bytes(&[]))),
                    )
                };
                let key = match im {
                    Match::Glyph => ci,
                    Match::Class(cd) => class_def(cd, g),
                };
                if key >= st.u16(sets_at)? {
                    return None;
                }
                let set = st.offset16(sets_at + 2 + key as usize * 2)?;
                let n = set.u16(0)? as usize;
                for r in 0..n.min(MAX_RULES) {
                    let Some(rule) = set.offset16(2 + r * 2) else {
                        continue;
                    };
                    let Some(bc) = rule.u16(0) else { continue };
                    let bc = bc as usize;
                    let in_at = 2 + bc * 2;
                    let Some(ic) = rule.u16(in_at) else { continue };
                    let ic = ic as usize;
                    let la_at = in_at + 2 + ic.saturating_sub(1) * 2;
                    let Some(lac) = rule.u16(la_at) else { continue };
                    let lac = lac as usize;
                    let lc_at = la_at + 2 + lac * 2;
                    let Some(lc) = rule.u16(lc_at) else { continue };
                    let test_in = |k: usize, glyph: u16| {
                        rule.u16(in_at + 2 + (k - 1) * 2)
                            .is_some_and(|v| im.test(glyph, v))
                    };
                    let Some(pos) = self.match_input(i, ic, props, test_in) else {
                        continue;
                    };
                    let test_bt = |k: usize, glyph: u16| {
                        rule.u16(2 + k * 2).is_some_and(|v| bm.test(glyph, v))
                    };
                    if !self.match_backtrack(i, bc, props, test_bt) {
                        continue;
                    }
                    let last = pos.last().copied().unwrap_or(i);
                    let test_la = |k: usize, glyph: u16| {
                        rule.u16(la_at + 2 + k * 2)
                            .is_some_and(|v| lm.test(glyph, v))
                    };
                    if !self.match_lookahead(last, lac, props, test_la) {
                        continue;
                    }
                    let rec = read_records(rule, lc_at + 2, lc as usize);
                    return Some(Self::frame(pos, rec));
                }
                None
            }
            3 => {
                let bc = st.u16(2)? as usize;
                let in_at = 4 + bc * 2;
                let ic = st.u16(in_at)? as usize;
                let la_at = in_at + 2 + ic * 2;
                let lac = st.u16(la_at)? as usize;
                let lc_at = la_at + 2 + lac * 2;
                let lc = st.u16(lc_at)? as usize;
                if ic == 0 {
                    return None;
                }
                coverage(st.offset16(in_at + 2)?, g)?;
                let cov_test = |base: usize| {
                    move |k: usize, glyph: u16| {
                        st.offset16(base + k * 2)
                            .and_then(|c| coverage(c, glyph))
                            .is_some()
                    }
                };
                let pos = self.match_input(i, ic, props, cov_test(in_at + 2))?;
                if !self.match_backtrack(i, bc, props, cov_test(4)) {
                    return None;
                }
                let last = pos.last().copied().unwrap_or(i);
                if !self.match_lookahead(last, lac, props, cov_test(la_at + 2)) {
                    return None;
                }
                Some(Self::frame(pos, read_records(st, lc_at + 2, lc)))
            }
            _ => None,
        }
    }

    // ---- GPOS ---------------------------------------------------------------------------

    fn add_value(&mut self, i: usize, v: (i32, i32, i32)) {
        if let Some(g) = self.buf.get_mut(i) {
            g.x_off = g.x_off.saturating_add(v.0);
            g.y_off = g.y_off.saturating_add(v.1);
            g.x_adv = g.x_adv.saturating_add(v.2);
        }
    }

    fn single_pos(&mut self, st: Bytes<'a>, i: usize) -> Option<Outcome> {
        let g = self.glyph(i)?;
        let ci = coverage(st.offset16(2)?, g)? as usize;
        let vf = st.u16(4)?;
        let v = match st.u16(0)? {
            1 => read_value(st, 6, vf)?,
            2 => {
                if ci >= st.u16(6)? as usize {
                    return None;
                }
                read_value(st, 8 + ci * value_size(vf), vf)?
            }
            _ => return None,
        };
        self.add_value(i, v);
        Some(Outcome::Simple { next: i + 1 })
    }

    fn pair_pos(&mut self, st: Bytes<'a>, i: usize, props: Props) -> Option<Outcome> {
        let g1 = self.glyph(i)?;
        let ci = coverage(st.offset16(2)?, g1)? as usize;
        let vf1 = st.u16(4)?;
        let vf2 = st.u16(6)?;
        let j = self.next_index(i + 1, props)?;
        let g2 = self.glyph(j)?;
        let (s1, s2) = (value_size(vf1), value_size(vf2));
        let (v1, v2) = match st.u16(0)? {
            1 => {
                if ci >= st.u16(8)? as usize {
                    return None;
                }
                let set = st.offset16(10 + ci * 2)?;
                let n = set.u16(0)? as usize;
                let rec = 2 + s1 + s2;
                let (mut lo, mut hi) = (0usize, n);
                let mut found = None;
                while lo < hi {
                    let mid = lo + (hi - lo) / 2;
                    let at = 2 + mid * rec;
                    let second = set.u16(at)?;
                    match second.cmp(&g2) {
                        std::cmp::Ordering::Less => lo = mid + 1,
                        std::cmp::Ordering::Greater => hi = mid,
                        std::cmp::Ordering::Equal => {
                            found = Some(at + 2);
                            break;
                        }
                    }
                }
                let at = found?;
                (read_value(set, at, vf1)?, read_value(set, at + s1, vf2)?)
            }
            2 => {
                let c1 = class_def(st.offset16(8)?, g1) as usize;
                let c2 = class_def(st.offset16(10)?, g2) as usize;
                let n1 = st.u16(12)? as usize;
                let n2 = st.u16(14)? as usize;
                if c1 >= n1 || c2 >= n2 {
                    return None;
                }
                let at = 16 + (c1 * n2 + c2) * (s1 + s2);
                (read_value(st, at, vf1)?, read_value(st, at + s1, vf2)?)
            }
            _ => return None,
        };
        self.add_value(i, v1);
        self.add_value(j, v2);
        Some(Outcome::Simple {
            next: if vf2 != 0 { j + 1 } else { j },
        })
    }

    /// Mark-to-base (`lig` false) and mark-to-ligature (`lig` true).
    fn mark_base(&mut self, st: Bytes<'a>, i: usize, lig: bool) -> Option<Outcome> {
        if st.u16(0)? != 1 {
            return None;
        }
        let mark = *self.buf.get(i)?;
        let mi = coverage(st.offset16(2)?, mark.glyph)? as usize;
        let classes = st.u16(6)? as usize;
        let mark_array = st.offset16(8)?;
        let base_array = st.offset16(10)?;
        let j = self.prev_index(
            i,
            Props {
                flag: IGNORE_MARKS,
                mark_set: None,
            },
        )?;
        let base = *self.buf.get(j)?;
        let bi = coverage(st.offset16(4)?, base.glyph)? as usize;
        if mi >= mark_array.u16(0)? as usize {
            return None;
        }
        let class = mark_array.u16(2 + mi * 4)? as usize;
        if class >= classes {
            return None;
        }
        let m_anchor = anchor(mark_array.from(mark_array.u16(4 + mi * 4)? as usize)?)?;
        let b_anchor = if lig {
            if bi >= base_array.u16(0)? as usize {
                return None;
            }
            let attach = base_array.offset16(2 + bi * 2)?;
            let comps = attach.u16(0)? as usize;
            if comps == 0 {
                return None;
            }
            let comp = if mark.lig_id != 0 && mark.lig_id == base.lig_id && mark.lig_comp > 0 {
                (mark.lig_comp as usize).min(comps) - 1
            } else {
                comps - 1
            };
            anchor(attach.offset16(2 + (comp * classes + class) * 2)?)?
        } else {
            if bi >= base_array.u16(0)? as usize {
                return None;
            }
            anchor(base_array.offset16(2 + (bi * classes + class) * 2)?)?
        };
        self.attach(i, j, b_anchor, m_anchor);
        Some(Outcome::Simple { next: i + 1 })
    }

    fn mark_mark(&mut self, st: Bytes<'a>, i: usize, props: Props) -> Option<Outcome> {
        if st.u16(0)? != 1 {
            return None;
        }
        let m1 = self.glyph(i)?;
        let mi = coverage(st.offset16(2)?, m1)? as usize;
        let classes = st.u16(6)? as usize;
        let m1_array = st.offset16(8)?;
        let m2_array = st.offset16(10)?;
        let j = self.prev_index(
            i,
            Props {
                flag: props.flag & !(IGNORE_BASE | IGNORE_LIGATURES | IGNORE_MARKS),
                mark_set: props.mark_set,
            },
        )?;
        let prev = *self.buf.get(j)?;
        if prev.class != CLASS_MARK {
            return None;
        }
        let m2i = coverage(st.offset16(4)?, prev.glyph)? as usize;
        if mi >= m1_array.u16(0)? as usize || m2i >= m2_array.u16(0)? as usize {
            return None;
        }
        let class = m1_array.u16(2 + mi * 4)? as usize;
        if class >= classes {
            return None;
        }
        let m_anchor = anchor(m1_array.from(m1_array.u16(4 + mi * 4)? as usize)?)?;
        let b_anchor = anchor(m2_array.offset16(2 + (m2i * classes + class) * 2)?)?;
        self.attach(i, j, b_anchor, m_anchor);
        Some(Outcome::Simple { next: i + 1 })
    }

    fn attach(&mut self, i: usize, j: usize, base: (i32, i32), mark: (i32, i32)) {
        if let Some(g) = self.buf.get_mut(i) {
            g.x_off = base.0 - mark.0;
            g.y_off = base.1 - mark.1;
            g.attach = j as u32 + 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn features_toggle() {
        let f = enabled_features(
            &GSUB_DEFAULT,
            &[Feature::new(b"liga", 0), Feature::new(b"smcp", 1)],
        );
        assert!(!f.iter().any(|(t, _)| t == b"liga"));
        assert!(f.iter().any(|(t, v)| t == b"smcp" && *v == 1));
        assert!(f.iter().any(|(t, _)| t == b"ccmp"));
    }

    #[test]
    fn value_record_size() {
        assert_eq!(value_size(0), 0);
        assert_eq!(value_size(0x4), 2);
        assert_eq!(value_size(0x5), 4);
        assert_eq!(value_size(0xFF), 16);
    }
}
