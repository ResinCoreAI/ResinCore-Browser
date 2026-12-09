//! Inline formatting context (CSS 2.1 §9.4.2, §10.8): greedy line breaking at the cached break
//! opportunities, white-space trimming at line edges, floats beside lines, `text-align`
//! (justify adds space at the break opportunities inside the line, which include Thai word
//! boundaries), `text-indent`, and baseline alignment of line boxes. Of the other
//! `vertical-align` values only `top` and `bottom` of atomic inlines are applied (WP-L2b); the
//! rest align on the baseline.
//!
//! Line height: with `line-height: normal` every text piece contributes the metrics of the font
//! that actually shaped it (a Thai fallback font included); with any other `line-height` a text
//! piece contributes its first available font only, so fallback glyphs do not grow the line.
//! Half-leading comes from the `line-height`; the strut and each inline box contribute their
//! first available font. Nothing in a line box is clipped.

use crate::boxtree::{Ifc, Item, ItemKind, NONE, State};
use crate::flow::{AbsEntry, Engine, IKind, relative_offset};
use crate::fragment::Decoration;
use crate::geom::{add, sub};
use crate::measure::{edges, glyph_range, text_width};
use crate::style::{
    LayoutStyle, LineHeight, OverflowWrap, TextAlign, TextWrapStyle, VerticalAlign, Visibility,
    WhiteSpace,
};
use crate::text::{FontMetrics, GlyphRun};

/// Most lines `text-wrap: balance` balances (CSS Text 4 §6.2 lets the UA limit the work);
/// longer blocks wrap greedily.
pub(crate) const BALANCE_MAX_LINES: usize = 6;

/// Longest paragraph text (bytes) `text-wrap: balance` / `pretty` consider: each try of a
/// width breaks the paragraph again (`pretty` bisects the width twice).
const WRAP_STYLE_MAX_TEXT: usize = 4096;

/// Most break chunks of a paragraph `text-wrap: balance` balances.
const BALANCE_MAX_CHUNKS: usize = 512;

/// How a paragraph with `text-wrap: balance` / `pretty` is broken ([`Engine::wrap_plan`]).
enum WrapPlan {
    /// Greedy breaking with lines at most this wide.
    Width(i32),
    /// Line ends (all but the last line's).
    Breaks(Vec<Pos>),
}

/// What the greedy breaker makes of a paragraph at one line width ([`Engine::trial_lines`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Trial {
    /// Line boxes.
    lines: usize,
    /// A break chunk wider than its line was placed anyway (the width is too narrow).
    overflow: bool,
    /// Chunks with content (words) on the last line.
    last_words: usize,
}

/// Reusable buffers of the line builder.
#[derive(Default)]
pub(crate) struct Scratch {
    pieces: Vec<Piece>,
    opps: Vec<u32>,
    extras: Vec<i32>,
    open: Vec<u32>,
    float_done: Vec<bool>,
    deferred: Vec<u32>,
    /// Floats met by the last chunk: (item index, box).
    chunk_floats: Vec<(usize, u32)>,
    stack: Vec<(u32, i32, i32, u32)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pos {
    item: usize,
    off: u32,
}

#[derive(Clone, Copy, Debug)]
enum PK {
    Text { item: usize, a: u32, b: u32 },
    Start { bx: u32, cont: bool },
    End { bx: u32, cont: bool },
    Atomic { bx: u32, at: u32 },
    Abs { bx: u32, at: u32 },
}

#[derive(Clone, Copy, Debug)]
struct Piece {
    kind: PK,
    w: i32,
    x: i32,
    /// Justification opportunities inside this text piece: `opps[o0..o1]`, first gets `e0`.
    o0: u32,
    o1: u32,
}

struct Chunk {
    end: Pos,
    w: i32,
    trail: i32,
    content: bool,
    forced: bool,
}

/// `(top above baseline, bottom below baseline)` of an inline box or text with `line-height`
/// of `s` and font metrics `m` (CSS 2.1 §10.8.1, half-leading).
pub(crate) fn line_extent(s: &LayoutStyle, m: &FontMetrics) -> (i32, i32) {
    let a = m.ascent;
    let d = m.descent;
    let l = match s.line_height {
        LineHeight::Normal => add(add(a, d), m.line_gap),
        LineHeight::Number(n) => crate::geom::mul_div(s.font.size, n, 64),
        LineHeight::Px(v) => v,
    };
    // Half the leading above (halved toward zero, then floored to a whole pixel so the
    // baseline sits on the pixel grid when the ascent does), the rest below, as in Chrome's
    // `FontHeight::AddLeading`.
    let half = (sub(l, add(a, d)) / 2).div_euclid(crate::geom::PX) * crate::geom::PX;
    let top = add(a, half);
    (top, sub(l, top))
}

fn removable(ws: WhiteSpace) -> bool {
    ws != WhiteSpace::Pre
}

fn edge_start(st: &State, bx: u32, cb_w: i32) -> i32 {
    let e = edges(st.style(bx), cb_w);
    add(add(e.margin.left, e.border.left), e.padding.left)
}

fn edge_end(st: &State, bx: u32, cb_w: i32) -> i32 {
    let e = edges(st.style(bx), cb_w);
    add(add(e.margin.right, e.border.right), e.padding.right)
}

fn item_spans(it: &Item) -> (u32, u32) {
    match it.kind {
        ItemKind::Text {
            span_start,
            span_end,
            ..
        } => (span_start, span_end),
        _ => (0, 0),
    }
}

impl Engine<'_> {
    /// Free band `[left, right)` in content coordinates of frame `fi` at content-y `y`.
    fn line_band(&self, fi: usize, y: i32, h: i32) -> (i32, i32) {
        let f = &self.frames[fi];
        match self.bfcs.get(f.bfc as usize) {
            Some(b) if b.float_count() > 0 => {
                let (l, r) = b.band(add(f.bfc_y, y), h, f.bfc_x, add(f.bfc_x, f.w));
                (sub(l, f.bfc_x), sub(r, f.bfc_x))
            }
            _ => (0, f.w),
        }
    }

    fn next_break(ifc: &Ifc, off: u32) -> u32 {
        let i = ifc.breaks.partition_point(|&o| o <= off);
        ifc.breaks.get(i).copied().unwrap_or(ifc.text.len() as u32)
    }

    /// Measure from `pos` to the next break opportunity.
    fn scan_chunk(&mut self, ifc: &Ifc, cb_w: i32, pos: Pos, line_content: bool) -> Chunk {
        let st = self.st;
        let t_end = Self::next_break(ifc, pos.off);
        let n = ifc.items.len();
        let mut i = pos.item;
        let mut off = pos.off;
        let mut w = 0i32;
        let mut trail = 0i32;
        let mut content = false;
        let mut lc = line_content;
        let mut forced = false;
        self.scratch.chunk_floats.clear();
        let text = ifc.text.as_bytes();
        while i < n {
            let it = ifc.items[i];
            if it.start == it.end {
                if it.start > t_end {
                    break;
                }
                if it.start == t_end && !matches!(it.kind, ItemKind::End { .. }) && i != pos.item {
                    break;
                }
                match it.kind {
                    ItemKind::Start { bx, cont } | ItemKind::End { bx, cont } => {
                        if !cont {
                            let e = if matches!(it.kind, ItemKind::Start { .. }) {
                                edge_start(st, bx, cb_w)
                            } else {
                                edge_end(st, bx, cb_w)
                            };
                            w = add(w, e);
                            if e != 0 {
                                content = true;
                                lc = true;
                            }
                        }
                    }
                    ItemKind::Float(bx) => self.scratch.chunk_floats.push((i, bx)),
                    _ => {}
                }
                i += 1;
                continue;
            }
            if it.start >= t_end && !(i == pos.item && off < t_end) {
                break;
            }
            match it.kind {
                ItemKind::Text { .. } => {
                    let a = off.max(it.start);
                    let b = t_end.min(it.end);
                    let mut a2 = a;
                    if !lc && it.ws.collapses_spaces() {
                        while a2 < b && text.get(a2 as usize) == Some(&b' ') {
                            a2 += 1;
                        }
                    }
                    if a2 < b {
                        let spans = item_spans(&it);
                        let pw = text_width(ifc, spans, a2, b);
                        let piece = &text[a2 as usize..b as usize];
                        let k = piece.iter().rev().take_while(|&&c| c == b' ').count();
                        w = add(w, pw);
                        if k == piece.len() {
                            if removable(it.ws) {
                                trail = add(trail, pw);
                            }
                            if !it.ws.collapses_spaces() {
                                content = true;
                                lc = true;
                            }
                        } else {
                            content = true;
                            lc = true;
                            trail = if removable(it.ws) && k > 0 {
                                text_width(ifc, spans, b - k as u32, b)
                            } else {
                                0
                            };
                        }
                    }
                    if b < it.end {
                        off = b;
                        break;
                    }
                    off = it.end;
                    i += 1;
                }
                ItemKind::Atomic(bx) => {
                    let iw = self.indep.get(bx as usize).map_or(0, |x| x.w);
                    w = add(w, iw);
                    content = true;
                    lc = true;
                    trail = 0;
                    off = it.end;
                    i += 1;
                }
                ItemKind::Break => {
                    forced = true;
                    off = it.end;
                    i += 1;
                    break;
                }
                _ => {
                    i += 1;
                }
            }
        }
        if i < n && off < ifc.items[i].start {
            off = ifc.items[i].start;
        }
        if i >= n {
            off = ifc.text.len() as u32;
        }
        Chunk {
            end: Pos { item: i, off },
            w,
            trail,
            content,
            forced,
        }
    }

    /// Emergency break inside the chunk starting at `start` (`overflow-wrap: anywhere` /
    /// `break-word`): the longest prefix of whole clusters fitting `avail`, at least one.
    fn emergency_split(&self, ifc: &Ifc, start: Pos, end: Pos, avail: i32) -> Option<Pos> {
        let st = self.st;
        let mut x = 0i32;
        let mut first_content = true;
        let mut i = start.item;
        let text = ifc.text.as_bytes();
        while i < ifc.items.len()
            && (i < end.item || (i == end.item && end.off > ifc.items[i].start))
        {
            let it = ifc.items[i];
            let lo = if i == start.item {
                start.off.max(it.start)
            } else {
                it.start
            };
            let hi = if i == end.item {
                end.off.min(it.end)
            } else {
                it.end
            };
            match it.kind {
                ItemKind::Text { style, .. } => {
                    let wrap_any = st.style_at(style).overflow_wrap != OverflowWrap::Normal;
                    let (s0, s1) = item_spans(&it);
                    for s in ifc.spans.get(s0 as usize..s1 as usize).unwrap_or(&[]) {
                        let (ga, gb) = glyph_range(ifc, s, lo.max(s.start), hi.min(s.end));
                        let mut g = ga;
                        while g < gb {
                            let cl = ifc.clusters[g as usize];
                            // Width of the whole cluster starting at g.
                            let mut g2 = g;
                            let mut cw = 0i32;
                            while g2 < gb && ifc.clusters[g2 as usize] == cl {
                                cw = add(cw, ifc.advances[g2 as usize]);
                                g2 += 1;
                            }
                            let leading_space = first_content
                                && it.ws.collapses_spaces()
                                && text.get(cl as usize) == Some(&b' ');
                            if !leading_space {
                                if add(x, cw) > avail && !first_content && wrap_any {
                                    return Some(Pos { item: i, off: cl });
                                }
                                x = add(x, cw);
                                first_content = false;
                            }
                            g = g2;
                        }
                    }
                }
                ItemKind::Atomic(bx) => {
                    x = add(x, self.indep.get(bx as usize).map_or(0, |v| v.w));
                    first_content = false;
                }
                ItemKind::Start { bx, cont: false } => x = add(x, edge_start(st, bx, avail)),
                ItemKind::End { bx, cont: false } => x = add(x, edge_end(st, bx, avail)),
                _ => {}
            }
            i += 1;
        }
        None
    }

    /// Break the paragraph greedily with every line `w` wide (the first `w - indent`), as
    /// [`Engine::layout_lines`] does without floats, and count the lines; `None` past
    /// `max_lines` lines.
    fn trial_lines(
        &mut self,
        ifc: &Ifc,
        cb_w: i32,
        w: i32,
        indent: i32,
        max_lines: usize,
    ) -> Option<Trial> {
        let n = ifc.items.len();
        let mut pos = Pos { item: 0, off: 0 };
        let mut t = Trial {
            lines: 0,
            overflow: false,
            last_words: 0,
        };
        let mut first = true;
        let mut guard = 0usize;
        let max_iter = n.saturating_mul(4) + ifc.text.len().saturating_mul(2) + 64;
        while pos.item < n {
            let avail = if first { sub(w, indent) } else { w };
            let start = pos;
            let mut lw = 0i32;
            let mut ltrail = 0i32;
            let mut lcontent = false;
            let mut words = 0usize;
            while pos.item < n {
                guard += 1;
                if guard > max_iter {
                    return None;
                }
                let chunk = self.scan_chunk(ifc, cb_w, pos, lcontent);
                if chunk.end == pos {
                    pos.item += 1;
                    pos.off = ifc
                        .items
                        .get(pos.item)
                        .map_or(ifc.text.len() as u32, |i| i.start);
                    continue;
                }
                let new_w = add(lw, chunk.w);
                let new_trail = if chunk.content {
                    chunk.trail
                } else {
                    add(ltrail, chunk.trail)
                };
                let fits = sub(new_w, new_trail) <= avail;
                if !fits && lcontent {
                    break;
                }
                if !fits && chunk.content {
                    t.overflow = true;
                }
                lw = new_w;
                ltrail = new_trail;
                lcontent |= chunk.content;
                words += usize::from(chunk.content);
                pos = chunk.end;
                if chunk.forced {
                    break;
                }
            }
            t.lines += 1;
            t.last_words = words;
            first = false;
            if t.lines > max_lines {
                return None;
            }
            if pos == start {
                break;
            }
        }
        Some(t)
    }

    /// How `text-wrap: balance` / `pretty` breaks the paragraph of frame `fi` (CSS Text 4
    /// §6.2), or `None` for greedy breaking at the full width. Both keep to paragraphs no
    /// float narrows, without forced breaks, whose words all fit the full width.
    ///
    /// `balance` ([`Engine::balance_breaks`]): for 2 to [`BALANCE_MAX_LINES`] lines, the
    /// breaks that keep the line count of greedy breaking and make the lines as even as
    /// possible. `pretty`: when the last line holds a single word, the widest line width
    /// that brings a second word down to it and keeps the line count.
    fn wrap_plan(
        &mut self,
        fi: usize,
        ifc: &Ifc,
        style: TextWrapStyle,
        indent: i32,
        strut_h: i32,
    ) -> Option<WrapPlan> {
        if style == TextWrapStyle::Auto || ifc.text.len() > WRAP_STYLE_MAX_TEXT {
            return None;
        }
        let full = self.frames[fi].w;
        if full <= 0
            || ifc
                .items
                .iter()
                .any(|it| matches!(it.kind, ItemKind::Float(_) | ItemKind::Break))
            || self.line_band(fi, 0, strut_h.saturating_mul(BALANCE_MAX_LINES as i32)) != (0, full)
        {
            return None;
        }
        let max_lines = match style {
            TextWrapStyle::Balance => BALANCE_MAX_LINES,
            _ => usize::MAX,
        };
        let at_full = self.trial_lines(ifc, full, full, indent, max_lines)?;
        if at_full.lines < 2 || at_full.overflow {
            return None;
        }
        if style == TextWrapStyle::Balance {
            return self
                .balance_breaks(ifc, full, indent, at_full.lines)
                .map(WrapPlan::Breaks);
        }
        // `pretty`: only an orphan (a last line of one word) is worth a change.
        if at_full.last_words != 1 {
            return None;
        }
        let same = |t: Option<Trial>| t.filter(|t| t.lines == at_full.lines && !t.overflow);
        // Narrowest width with the same line count: `hi` keeps it, `lo` does not.
        let (mut lo, mut hi) = (0i32, full);
        while sub(hi, lo) > 1 {
            let mid = lo + (hi - lo) / 2;
            if same(self.trial_lines(ifc, full, mid, indent, at_full.lines)).is_some() {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        let narrow = same(self.trial_lines(ifc, full, hi, indent, at_full.lines))?;
        if narrow.last_words < 2 {
            return None;
        }
        // Widest width that still has two words on the last line: `lo` has, `hi` has not.
        let (mut lo, mut hi) = (hi, full);
        while sub(hi, lo) > 1 {
            let mid = lo + (hi - lo) / 2;
            match same(self.trial_lines(ifc, full, mid, indent, at_full.lines)) {
                Some(t) if t.last_words >= 2 => lo = mid,
                _ => hi = mid,
            }
        }
        Some(WrapPlan::Width(lo))
    }

    /// Breaks of a balanced paragraph of `lines` lines (`text-wrap: balance`): the line
    /// ends (all but the last) that minimize the sum of the squared differences between
    /// each line's width and the mean line width, every line fitting `full` (the first
    /// `full - indent`). Of equally good breaks the earliest wins (a shorter line first),
    /// as in browsers. `None` if the paragraph has too many break chunks.
    fn balance_breaks(
        &mut self,
        ifc: &Ifc,
        full: i32,
        indent: i32,
        lines: usize,
    ) -> Option<Vec<Pos>> {
        // The paragraph as one line of break chunks, with their ends.
        let n = ifc.items.len();
        let mut chunks: Vec<Chunk> = Vec::new();
        let mut pos = Pos { item: 0, off: 0 };
        let mut lcontent = false;
        while pos.item < n {
            if chunks.len() >= BALANCE_MAX_CHUNKS {
                return None;
            }
            let c = self.scan_chunk(ifc, full, pos, lcontent);
            if c.end == pos || c.forced {
                return None;
            }
            lcontent |= c.content;
            pos = c.end;
            chunks.push(c);
        }
        let m = chunks.len();
        // A line may start at 0 or before a chunk with content.
        let starts = |j: usize| j == 0 || (j < m && chunks[j].content);
        // Width of the line made of all chunks (trailing white space hangs).
        let total = {
            let (mut w, mut trail) = (0i32, 0i32);
            for c in &chunks {
                w = add(w, c.w);
                trail = if c.content {
                    c.trail
                } else {
                    add(trail, c.trail)
                };
            }
            sub(w, trail)
        };
        let mean = i128::from(total) / lines as i128;
        const INF: i128 = i128::MAX;
        // best[k][i]: least cost of chunks `0..i` in `k` lines; prev[k][i]: start of line k.
        let mut best = vec![vec![INF; m + 1]; lines + 1];
        let mut prev = vec![vec![0usize; m + 1]; lines + 1];
        best[0][0] = 0;
        for k in 1..=lines {
            let avail = if k == 1 { sub(full, indent) } else { full };
            for i in 1..=m {
                if i < m && !starts(i) {
                    continue;
                }
                // Lines `j..i` for j going down: the width grows, the white space after the
                // last chunk with content hangs.
                let (mut w, mut trail, mut settled) = (0i32, 0i32, false);
                for j in (0..i).rev() {
                    let c = &chunks[j];
                    w = add(w, c.w);
                    if !settled {
                        trail = add(trail, c.trail);
                        settled = c.content;
                    }
                    let lw = sub(w, trail);
                    if lw > avail {
                        if settled {
                            break;
                        }
                        continue;
                    }
                    if best[k - 1][j] == INF || !starts(j) {
                        continue;
                    }
                    let d = i128::from(lw) - mean;
                    let cost = best[k - 1][j].saturating_add(d * d);
                    // `<=`: of equal costs the earliest start (j goes down) wins.
                    if cost <= best[k][i] {
                        best[k][i] = cost;
                        prev[k][i] = j;
                    }
                }
            }
        }
        if best[lines][m] == INF {
            return None;
        }
        let mut ends = vec![Pos { item: 0, off: 0 }; lines - 1];
        let mut i = m;
        for k in (1..=lines).rev() {
            let j = prev[k][i];
            if k > 1 {
                // Line k starts at chunk j, so line k - 1 ends where chunk j - 1 ends.
                ends[k - 2] = chunks[j - 1].end;
            }
            i = j;
        }
        Some(ends)
    }

    /// Lay out the lines of the IFC of frame `fi`; sets the frame's cursor to the content
    /// height.
    pub(crate) fn layout_lines(&mut self, fi: usize) {
        let st = self.st;
        let f = self.frames[fi].clone();
        let Some(b) = st.bx(f.bx) else { return };
        let Some(ifc) = st.ifcs.get(b.ifc as usize) else {
            return;
        };
        let cs = *st.style_at(b.style);
        let (_, cm) = st.font_of(b.style);
        let (st_top, st_bot) = line_extent(&cs, &cm);
        let strut_h = add(st_top, st_bot).max(1);
        let indent = cs.text_indent.resolve_or_zero(f.w);
        let plan = self.wrap_plan(fi, ifc, cs.text_wrap_style, indent, strut_h);
        let (wrap_w, line_ends) = match plan {
            Some(WrapPlan::Width(w)) => (Some(w), Vec::new()),
            Some(WrapPlan::Breaks(b)) => (None, b),
            None => (None, Vec::new()),
        };
        let mut line_no = 0usize;
        let n = ifc.items.len();
        self.scratch.open.clear();
        self.scratch.float_done.clear();
        self.scratch.float_done.resize(n.max(1), false);
        let mut y = 0i32;
        let mut pos = Pos { item: 0, off: 0 };
        let mut first = true;
        let mut guard = 0usize;
        let max_iter = n.saturating_mul(4) + ifc.text.len().saturating_mul(2) + 64;
        'lines: while pos.item < n {
            guard += 1;
            if guard > max_iter {
                self.truncated = true;
                break;
            }
            let (mut left, mut right) = self.line_band(fi, y, strut_h);
            let ind = if first { indent } else { 0 };
            let mut line_left = add(left, ind);
            let mut avail = sub(right, line_left);
            let start = pos;
            let mut lw = 0i32;
            let mut ltrail = 0i32;
            let mut lcontent = false;
            let mut forced = false;
            let mut placed_float = false;
            self.scratch.deferred.clear();
            loop {
                if pos.item >= n {
                    break;
                }
                // A planned line end (`text-wrap: balance`).
                if lcontent && line_ends.get(line_no) == Some(&pos) {
                    break;
                }
                let chunk = self.scan_chunk(ifc, f.w, pos, lcontent);
                if chunk.end == pos {
                    // No progress possible (defensive): skip one item.
                    pos.item += 1;
                    pos.off = ifc
                        .items
                        .get(pos.item)
                        .map_or(ifc.text.len() as u32, |i| i.start);
                    continue;
                }
                let new_w = add(lw, chunk.w);
                let new_trail = if chunk.content {
                    chunk.trail
                } else {
                    add(ltrail, chunk.trail)
                };
                let fit_avail = match wrap_w {
                    Some(ww) => avail.min(sub(ww, ind)),
                    None => avail,
                };
                let fits = sub(new_w, new_trail) <= fit_avail;
                if !fits && lcontent {
                    break;
                }
                if !fits && !lcontent && chunk.content {
                    // Nothing fits beside floats: move below the next float bottom.
                    if !placed_float && (left > 0 || right < f.w) {
                        let f2 = &self.frames[fi];
                        if let Some(nb) = self
                            .bfcs
                            .get(f2.bfc as usize)
                            .and_then(|bf| bf.next_bottom(add(f2.bfc_y, y), strut_h))
                        {
                            let ny = sub(nb, f2.bfc_y);
                            if ny > y {
                                y = ny;
                                pos = start;
                                continue 'lines;
                            }
                        }
                    }
                    if let Some(split) = self.emergency_split(ifc, pos, chunk.end, sub(avail, lw)) {
                        if split != pos {
                            pos = split;
                            break;
                        }
                    }
                }
                lw = new_w;
                ltrail = new_trail;
                let had_content = lcontent;
                lcontent |= chunk.content;
                pos = chunk.end;
                // Floats met in this chunk: on this line if they fit, else after it.
                let floats = std::mem::take(&mut self.scratch.chunk_floats);
                for &(ii, fb) in &floats {
                    if self.scratch.float_done.get(ii).copied().unwrap_or(true) {
                        continue;
                    }
                    self.scratch.float_done[ii] = true;
                    let fw = self.indep.get(fb as usize).map_or(0, |v| v.w);
                    if !had_content || fw <= sub(avail, sub(lw, ltrail)) {
                        self.place_float(fi, fb, y);
                        placed_float = true;
                        let (l2, r2) = self.line_band(fi, y, strut_h);
                        left = l2;
                        right = r2;
                        line_left = add(left, ind);
                        avail = sub(right, line_left);
                    } else {
                        self.scratch.deferred.push(fb);
                    }
                }
                self.scratch.chunk_floats = floats;
                if chunk.forced {
                    forced = true;
                    break;
                }
            }
            let last = pos.item >= n;
            let h = self.emit_line(fi, ifc, start, pos, y, line_left, avail, last, forced);
            line_no += 1;
            if h > 0 || forced {
                first = false;
            }
            y = add(y, h);
            let deferred = std::mem::take(&mut self.scratch.deferred);
            for &fb in &deferred {
                self.place_float(fi, fb, y);
            }
            self.scratch.deferred = deferred;
            if pos == start {
                break;
            }
        }
        // Floats never reached by a line (e.g. after the last content).
        for (ii, it) in ifc.items.iter().enumerate() {
            if let ItemKind::Float(fb) = it.kind {
                if !self.scratch.float_done.get(ii).copied().unwrap_or(true) {
                    self.scratch.float_done[ii] = true;
                    self.place_float(fi, fb, y);
                }
            }
        }
        self.frames[fi].cursor = y;
    }

    /// Build one line box from `start` to `end`; returns its height (0 for an empty line).
    #[allow(clippy::too_many_arguments)]
    fn emit_line(
        &mut self,
        fi: usize,
        ifc: &Ifc,
        start: Pos,
        end: Pos,
        y: i32,
        line_left: i32,
        avail: i32,
        last: bool,
        forced: bool,
    ) -> i32 {
        let st = self.st;
        let f = self.frames[fi].clone();
        let cb_w = f.w;
        let Some(cbox) = st.bx(f.bx) else { return 0 };
        let cs = *st.style_at(cbox.style);
        let text = ifc.text.as_bytes();
        let mut pieces = std::mem::take(&mut self.scratch.pieces);
        pieces.clear();
        // Pass 1: pieces.
        let mut i = start.item;
        while i < ifc.items.len() && i <= end.item {
            let it = ifc.items[i];
            let lo = if i == start.item {
                start.off.max(it.start)
            } else {
                it.start
            };
            let hi = if i == end.item {
                end.off.min(it.end)
            } else {
                it.end
            };
            if i == end.item && (it.start == it.end || hi <= lo) {
                break;
            }
            let kind = match it.kind {
                ItemKind::Text { .. } if hi > lo => Some(PK::Text {
                    item: i,
                    a: lo,
                    b: hi,
                }),
                ItemKind::Start { bx, cont } => Some(PK::Start { bx, cont }),
                ItemKind::End { bx, cont } => Some(PK::End { bx, cont }),
                ItemKind::Atomic(bx) => Some(PK::Atomic { bx, at: it.start }),
                ItemKind::Abs(bx) => Some(PK::Abs { bx, at: it.start }),
                _ => None,
            };
            if let Some(kind) = kind {
                pieces.push(Piece {
                    kind,
                    w: 0,
                    x: 0,
                    o0: 0,
                    o1: 0,
                });
            }
            i += 1;
        }
        // Leading collapsible spaces.
        for p in pieces.iter_mut() {
            match &mut p.kind {
                PK::Text { item, a, b } => {
                    let ws = ifc.items[*item].ws;
                    if !ws.collapses_spaces() {
                        break;
                    }
                    while *a < *b && text.get(*a as usize) == Some(&b' ') {
                        *a += 1;
                    }
                    if *a < *b {
                        break;
                    }
                }
                PK::Atomic { .. } => break,
                PK::Start { bx, cont: false } if edge_start(st, *bx, cb_w) != 0 => break,
                PK::End { bx, cont: false } if edge_end(st, *bx, cb_w) != 0 => break,
                _ => {}
            }
        }
        // Trailing removable spaces.
        for p in pieces.iter_mut().rev() {
            match &mut p.kind {
                PK::Text { item, a, b } => {
                    if !removable(ifc.items[*item].ws) {
                        break;
                    }
                    while *b > *a && text.get(*b as usize - 1) == Some(&b' ') {
                        *b -= 1;
                    }
                    if *a < *b {
                        break;
                    }
                }
                PK::Atomic { .. } => break,
                _ => {}
            }
        }
        // Widths and content.
        let mut content = false;
        let mut natural = 0i32;
        let mut first_off: Option<u32> = None;
        let mut last_off = 0u32;
        for p in pieces.iter_mut() {
            p.w = match p.kind {
                PK::Text { item, a, b } => {
                    if a < b {
                        content = true;
                        first_off.get_or_insert(a);
                        last_off = b;
                        text_width(ifc, item_spans(&ifc.items[item]), a, b)
                    } else {
                        0
                    }
                }
                PK::Start { bx, cont } => {
                    let e = if cont { 0 } else { edge_start(st, bx, cb_w) };
                    content |= e != 0;
                    e
                }
                PK::End { bx, cont } => {
                    let e = if cont { 0 } else { edge_end(st, bx, cb_w) };
                    content |= e != 0;
                    e
                }
                PK::Atomic { bx, at } => {
                    content = true;
                    first_off.get_or_insert(at);
                    last_off = at + 3;
                    self.indep.get(bx as usize).map_or(0, |v| v.w)
                }
                PK::Abs { .. } => 0,
            };
            natural = add(natural, p.w);
        }
        let real = content || forced;
        // Alignment and justification.
        let free = sub(avail, natural);
        self.scratch.opps.clear();
        let mut align_off = 0;
        let mut per = 0;
        let mut rem = 0;
        match cs.text_align {
            TextAlign::Left => {}
            TextAlign::Right => align_off = free.max(0),
            TextAlign::Center => align_off = (free / 2).max(0),
            TextAlign::Justify => {
                if !last && !forced && free > 0 {
                    if let Some(fo) = first_off {
                        let lo = ifc.breaks.partition_point(|&o| o <= fo);
                        let hi = ifc.breaks.partition_point(|&o| o < last_off);
                        if hi > lo {
                            self.scratch.opps.extend_from_slice(&ifc.breaks[lo..hi]);
                            let cnt = (hi - lo) as i32;
                            per = free / cnt;
                            rem = free % cnt;
                        }
                    }
                }
            }
        }
        let opps_len = self.scratch.opps.len();
        let extra_of = |k: usize| -> i32 { per + i32::from((k as i32) < rem) };
        self.scratch.extras.clear();
        self.scratch.extras.extend((0..opps_len).map(extra_of));
        let mut x = add(line_left, align_off);
        let mut k = 0usize;
        for p in pieces.iter_mut() {
            let at = match p.kind {
                PK::Text { a, .. } => a,
                PK::Atomic { at, .. } | PK::Abs { at, .. } => at,
                _ => u32::MAX,
            };
            while k < opps_len && self.scratch.opps[k] <= at && at != u32::MAX {
                x = add(x, extra_of(k));
                k += 1;
            }
            p.x = x;
            if let PK::Text { b, .. } = p.kind {
                p.o0 = k as u32;
                let mut inside = 0;
                while k < opps_len && self.scratch.opps[k] <= b {
                    inside = add(inside, extra_of(k));
                    k += 1;
                }
                p.o1 = k as u32;
                p.w = add(p.w, inside);
            }
            x = add(x, p.w);
        }
        let line_end_x = x;
        // Vertical metrics.
        let mut top = 0i32;
        let mut bot = 0i32;
        // Tallest atomic inlines with `vertical-align: top` / `bottom` (margin boxes).
        let mut top_h = 0i32;
        let mut bottom_h = 0i32;
        let mut has_metric = false;
        let mut acc = |t: i32, b: i32, top: &mut i32, bot: &mut i32| {
            if !has_metric {
                *top = t;
                *bot = b;
                has_metric = true;
            } else {
                *top = (*top).max(t);
                *bot = (*bot).max(b);
            }
        };
        if real {
            let (_, m) = st.font_of(cbox.style);
            let (t, b) = line_extent(&cs, &m);
            acc(t, b, &mut top, &mut bot);
            for &ob in &self.scratch.open {
                let (_, m) = st.font_of(st.bx(ob).map_or(0, |x| x.style));
                let (t, b) = line_extent(st.style(ob), &m);
                acc(t, b, &mut top, &mut bot);
            }
            for p in pieces.iter() {
                match p.kind {
                    PK::Start { bx, .. } => {
                        let (_, m) = st.font_of(st.bx(bx).map_or(0, |x| x.style));
                        let (t, b) = line_extent(st.style(bx), &m);
                        acc(t, b, &mut top, &mut bot);
                    }
                    PK::Text { item, a, b } if a < b => {
                        let it = &ifc.items[item];
                        if let ItemKind::Text {
                            style,
                            span_start,
                            span_end,
                            ..
                        } = it.kind
                        {
                            let s = st.style_at(style);
                            if s.line_height == LineHeight::Normal {
                                // `line-height: normal`: every font that shaped the text,
                                // fallback fonts included, contributes its metrics.
                                for sp in ifc
                                    .spans
                                    .get(span_start as usize..span_end as usize)
                                    .unwrap_or(&[])
                                {
                                    if sp.start < b && sp.end > a {
                                        let (t, bb) = line_extent(s, &sp.metrics);
                                        acc(t, bb, &mut top, &mut bot);
                                    }
                                }
                            } else {
                                // Any other `line-height`: the inline box height comes from
                                // the line height and the first available font only
                                // (CSS 2.1 §10.8.1); glyphs of fallback fonts do not grow
                                // the line box, as in Chrome and Firefox.
                                let (_, m) = st.font_of(style);
                                let (t, bb) = line_extent(s, &m);
                                acc(t, bb, &mut top, &mut bot);
                            }
                        }
                    }
                    PK::Atomic { bx, .. } => {
                        if let Some(v) = self.indep.get(bx as usize) {
                            match st.style(bx).vertical_align {
                                VerticalAlign::Top => top_h = top_h.max(v.h),
                                VerticalAlign::Bottom => bottom_h = bottom_h.max(v.h),
                                _ => acc(v.baseline, sub(v.h, v.baseline), &mut top, &mut bot),
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        // Atomic inlines aligned to the line box top or bottom (CSS 2.1 §10.8): the line box
        // grows to hold them, below the baseline-aligned content for `top`, above it for
        // `bottom`.
        bot = add(bot, sub(top_h, add(top, bot)).max(0));
        top = add(top, sub(bottom_h, add(top, bot)).max(0));
        let h = if real { add(top, bot).max(0) } else { 0 };
        let baseline = add(y, top);
        // Pass 2: fragments.
        let cx = add(f.border.left, f.padding.left);
        let cy = add(f.border.top, f.padding.top);
        let mut stack = std::mem::take(&mut self.scratch.stack);
        stack.clear();
        stack.push((f.frag, 0, 0, NONE));
        let line_start_x = pieces.first().map_or(add(line_left, align_off), |p| p.x);
        // Whether text or an atomic inline precedes the current piece on this line.
        let mut content_before = false;
        if real {
            let open = self.scratch.open.clone();
            for ob in open {
                self.open_inline_frag(
                    &mut stack,
                    ob,
                    true,
                    add(cx, line_start_x),
                    add(cy, baseline),
                    cb_w,
                    f.spec_h,
                );
            }
        }
        for &p in pieces.iter() {
            match p.kind {
                PK::Start { bx, cont } => {
                    self.scratch.open.push(bx);
                    if real {
                        let e = edges(st.style(bx), cb_w);
                        let ml = if cont { 0 } else { e.margin.left };
                        self.open_inline_frag(
                            &mut stack,
                            bx,
                            cont,
                            add(add(cx, p.x), ml),
                            add(cy, baseline),
                            cb_w,
                            f.spec_h,
                        );
                    }
                }
                PK::End { bx, cont } => {
                    if let Some(oi) = self.scratch.open.iter().rposition(|&o| o == bx) {
                        self.scratch.open.remove(oi);
                    }
                    if real {
                        if let Some(si) = stack.iter().rposition(|s| s.3 == bx) {
                            let e = edges(st.style(bx), cb_w);
                            let right = if cont {
                                add(cx, p.x)
                            } else {
                                add(add(cx, p.x), add(e.border.right, e.padding.right))
                            };
                            while stack.len() > si {
                                let (fr, ox, _, sbx) = stack.pop().unwrap_or((NONE, 0, 0, NONE));
                                if fr == NONE {
                                    break;
                                }
                                let fx = &mut self.frags[fr as usize];
                                if sbx == bx {
                                    fx.w = sub(right, ox).max(0);
                                    if !cont {
                                        fx.border.right = e.border.right;
                                    }
                                } else {
                                    fx.w = sub(right, ox).max(0);
                                }
                            }
                        }
                    }
                }
                PK::Text { item, a, b } if a < b && real => {
                    content_before = true;
                    self.text_frags(ifc, item, a, b, &p, &stack, add(cx, p.x), add(cy, baseline));
                }
                PK::Atomic { bx, .. } => {
                    content_before = true;
                    if let Some(v) = self.indep.get(bx as usize).copied() {
                        let (pf, ox, oy, _) = *stack.last().unwrap_or(&(f.frag, 0, 0, NONE));
                        let ax = add(add(cx, p.x), v.margin.left);
                        let box_top = match st.style(bx).vertical_align {
                            VerticalAlign::Top => add(cy, y),
                            VerticalAlign::Bottom => sub(add(add(cy, y), h), v.h),
                            _ => sub(add(cy, baseline), v.baseline),
                        };
                        let ay = add(box_top, v.margin.top);
                        if let Some(fr) = self.frags.get_mut(v.frag as usize) {
                            fr.x = sub(ax, ox);
                            fr.y = sub(ay, oy);
                        }
                        self.attach(pf, v.frag);
                    }
                }
                PK::Abs { bx, .. } => {
                    let cb = st.bx(bx).map_or(0, |x| x.cb);
                    // A box that was block-level would have started a block of its own: at
                    // the content edge (blocks ignore floats), below any content before it.
                    let (sx, sy) = if st.style(bx).static_block_level {
                        (cx, add(cy, if content_before { add(y, h) } else { y }))
                    } else {
                        (add(cx, p.x), add(cy, y))
                    };
                    self.abs.push(AbsEntry {
                        bx,
                        cb,
                        static_frag: f.frag,
                        sx,
                        sy,
                        done: false,
                    });
                    let idx = (self.abs.len() - 1) as u32;
                    self.abs_by_cb.entry(cb).or_default().push(idx);
                }
                _ => {}
            }
        }
        // Inline boxes continuing on the next line end at the line end.
        while stack.len() > 1 {
            let (fr, ox, _, _) = stack.pop().unwrap_or((NONE, 0, 0, NONE));
            if let Some(fx) = self.frags.get_mut(fr as usize) {
                fx.w = sub(add(cx, line_end_x), ox).max(0);
            }
        }
        self.scratch.stack = stack;
        self.scratch.pieces = pieces;
        if h > 0 && !self.multicol.is_empty() {
            self.lines.push((f.frag, add(cy, y), add(add(cy, y), h)));
        }
        if h > 0 || real {
            let fr = &mut self.frames[fi];
            fr.first_baseline.get_or_insert(baseline);
            fr.last_baseline = Some(baseline);
            let (bfc, by) = (fr.bfc, fr.bfc_y);
            self.resolve_markers(bfc, add(by, baseline));
        }
        h
    }

    /// Open a line piece of inline box `bx` at container-border-box `x`, baseline `base_y`.
    #[allow(clippy::too_many_arguments)]
    fn open_inline_frag(
        &mut self,
        stack: &mut Vec<(u32, i32, i32, u32)>,
        bx: u32,
        cont: bool,
        x: i32,
        base_y: i32,
        cb_w: i32,
        cb_h: Option<i32>,
    ) {
        let st = self.st;
        let Some(b) = st.bx(bx) else { return };
        let s = *st.style_at(b.style);
        let e = edges(&s, cb_w);
        let (_, m) = st.font_of(b.style);
        let top = sub(sub(sub(base_y, m.ascent), e.padding.top), e.border.top);
        let h = add(
            add(m.ascent, m.descent),
            add(e.padding.vertical(), e.border.vertical()),
        );
        let frag = self.new_frag(IKind::Box { style: b.style }, b.node);
        let (pf, ox, oy, _) = *stack.last().unwrap_or(&(NONE, 0, 0, NONE));
        {
            let fr = &mut self.frags[frag as usize];
            fr.bx = bx;
            fr.x = sub(x, ox);
            fr.y = sub(top, oy);
            fr.h = h.max(0);
            fr.bottom = h.max(0);
            fr.border = crate::geom::Edges {
                top: e.border.top,
                right: 0,
                bottom: e.border.bottom,
                left: if cont { 0 } else { e.border.left },
            };
            if s.position == crate::style::Position::Relative {
                fr.rel = relative_offset(&s, cb_w, cb_h);
            }
        }
        self.attach(pf, frag);
        stack.push((frag, x, top, bx));
    }

    /// Text fragments of piece `[a, b)` (one per font span), with justification applied.
    #[allow(clippy::too_many_arguments)]
    fn text_frags(
        &mut self,
        ifc: &Ifc,
        item: usize,
        a: u32,
        b: u32,
        p: &Piece,
        stack: &[(u32, i32, i32, u32)],
        x0: i32,
        base_y: i32,
    ) {
        let st = self.st;
        let it = ifc.items[item];
        let ItemKind::Text {
            style,
            deco,
            span_start,
            span_end,
        } = it.kind
        else {
            return;
        };
        let s = *st.style_at(style);
        let (pf, ox, oy, _) = *stack.last().unwrap_or(&(NONE, 0, 0, NONE));
        let mut x = x0;
        let opps: Vec<(u32, i32)> = (p.o0..p.o1)
            .filter_map(|k| {
                let o = *self.scratch.opps.get(k as usize)?;
                let e = *self.scratch.extras.get(k as usize)?;
                Some((o, e))
            })
            .collect();
        for sp in ifc
            .spans
            .get(span_start as usize..span_end as usize)
            .unwrap_or(&[])
        {
            let lo = a.max(sp.start);
            let hi = b.min(sp.end);
            if lo >= hi {
                continue;
            }
            let (ga, gb) = glyph_range(ifc, sp, lo, hi);
            let mut run = GlyphRun::default();
            // Text from a DOM text node: the fragment's node is that text node and its
            // clusters are byte offsets into the node's data (phase-3 hit testing).
            let src = ifc.source(lo).map(|(n, _)| n);
            for g in ga..gb {
                let gi = g as usize;
                run.glyphs.push(ifc.glyphs[gi]);
                run.advances.push(ifc.advances[gi]);
                run.offsets.push(ifc.offsets[gi]);
                run.clusters.push(match src {
                    Some(_) => ifc.source(ifc.clusters[gi]).map_or(0, |(_, d)| d),
                    None => ifc.clusters[gi].saturating_sub(lo),
                });
            }
            // Justification: space after the last glyph before each opportunity.
            for &(o, extra) in &opps {
                if o <= lo || o > hi {
                    continue;
                }
                let cl = &ifc.clusters[ga as usize..gb as usize];
                let idx = cl.partition_point(|&c| c < o);
                if idx > 0 {
                    if let Some(adv) = run.advances.get_mut(idx - 1) {
                        *adv = add(*adv, extra);
                    }
                }
            }
            let w = run.width();
            if s.visibility == Visibility::Visible && !run.is_empty() {
                let m = sp.metrics;
                let decoration = Decoration {
                    underline: deco.underline,
                    line_through: deco.line_through,
                    color: deco.color,
                    thickness: m.underline_thickness.max(s.font.size / 16).max(1),
                    underline_offset: if m.underline_offset > 0 {
                        m.underline_offset
                    } else {
                        (m.descent / 2).max(1)
                    },
                    line_through_offset: -(if m.strikeout_offset > 0 {
                        m.strikeout_offset
                    } else {
                        m.ascent * 3 / 10
                    }),
                };
                let frag = self.new_frag(
                    IKind::Text {
                        run: std::sync::Arc::new(run),
                        font: sp.font,
                        size: s.font.size,
                        color: s.color,
                        deco: decoration,
                    },
                    src,
                );
                {
                    let fr = &mut self.frags[frag as usize];
                    fr.x = sub(x, ox);
                    fr.y = sub(base_y, oy);
                    fr.w = w;
                    fr.bottom = m.descent.max(0);
                }
                self.attach(pf, frag);
            }
            x = add(x, w);
        }
    }
}
