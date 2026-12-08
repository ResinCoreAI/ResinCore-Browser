//! Multi-column layout, CSS Multi-column Layout 1 (layout-m5 design §3).
//!
//! A block container whose `column-count` or `column-width` is not `auto` is a multi-column
//! container. It establishes a block formatting context ([`crate::overflow::makes_bfc`]).
//!
//! # How it works
//!
//! Layout here is "lay out once, then cut": the engine has no fragmentation machinery, and
//! a second engine for paginated flow would double the block layout code.
//!
//! 1. [`start`] (from `flow::start_frame`): the column count and width come from the
//!    pseudo-algorithm of §3.4. The frame's content width becomes the column width, so the
//!    contents are laid out as one tall column. While a multi-column container is open,
//!    `inline` records every line box (`Engine::lines`) and incremental reuse is off for
//!    its descendants (their fragments are moved afterwards).
//! 2. [`finish`] (from `flow::finish_size`): the fragments of the tall column are cut into
//!    *units* — a line box with everything on it, or a box that is not split (a replaced
//!    element, an inline-block, a float, a box that clips, positions or is a formatting
//!    context of another kind). Plain in-flow blocks are not units: their children are
//!    looked at instead, and the block is *sliced*, one copy per column it crosses
//!    (`box-decoration-break: slice`, borders only where the box starts and ends).
//! 3. A break may go before any in-flow unit that no earlier in-flow unit straddles
//!    (class A and C break points, §8 of CSS Fragmentation 3). With `column-fill: balance`
//!    the column height is the smallest one that fits the content in `column-count`
//!    columns (binary search); with `column-fill: auto` and a definite height it is that
//!    height. Content past the last column makes overflow columns in the inline direction.
//! 4. Every unit moves to its column: right by the column's offset, up by the content
//!    height of the columns before it. The container's content height becomes the column
//!    height.
//!
//! # Known approximations
//!
//! - `column-span`, `column-rule-*`, `break-before` / `break-after` / `break-inside`,
//!   `orphans` / `widows` are not supported (the properties are not parsed).
//! - A unit taller than the column (a big image, a table) is not split; it overflows its
//!   column. A float or absolutely positioned box moves with the column of its top.
//! - Margins at a break are not truncated, and a sliced box keeps its padding at both
//!   ends of every slice only where the box starts or ends in that column.
//! - The content is laid out once at the column width: floats in a column do not see the
//!   column boundaries, and percentages resolve against the column width (as specified).

use crate::boxtree::{BoxKind, NONE, Placement};
use crate::flow::{Engine, IKind};
use crate::geom::{MAX_COORD, add, clamp, sub};
use crate::style::{ColumnFill, Display, DisplayInside, LayoutStyle, Length, Position};

use std::collections::HashMap;

/// Largest used column count (CSS Multi-column 1 lets UAs limit it; the CSS side clamps
/// `column-count` to the same value).
pub(crate) const MAX_COLUMNS: u32 = 1000;
/// Most slice copies made for one container; past it the container stays one column.
const MAX_SLICES: usize = 1 << 20;
/// Steps of the balancing binary search (enough for any `i32` range).
const BALANCE_STEPS: u32 = 40;

/// A multi-column container being laid out (`Engine::multicol`, innermost last).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Run {
    fi: usize,
    bx: u32,
    /// Content width of the container.
    full_w: i32,
    /// Column width.
    cw: i32,
    gap: i32,
    count: u32,
    /// `Engine::lines` length when the container started.
    lines0: usize,
}

/// Used `column-gap`: `normal` is `1em` in a multi-column container (CSS Multi-column 1
/// §4.1); percentages resolve against the content width.
fn gap(s: &LayoutStyle, avail: i32) -> i32 {
    match s.column_gap {
        Length::Auto => s.font.size.max(0),
        l => l.resolve_or_zero(avail).max(0),
    }
}

/// Column count and width of a container with style `s` and content width `u` (the
/// pseudo-algorithm of CSS Multi-column 1 §3.4), and the gap.
pub(crate) fn columns(s: &LayoutStyle, u: i32) -> (u32, i32, i32) {
    let u = u.clamp(0, MAX_COORD);
    let g = gap(s, u);
    let (ui, gi) = (i64::from(u), i64::from(g));
    let n = match s.column_width {
        None => i64::from(s.column_count.clamp(1, MAX_COLUMNS)),
        Some(w) => {
            let per = (i64::from(w.max(0)) + gi).max(1);
            let fit = ((ui + gi) / per).clamp(1, i64::from(MAX_COLUMNS));
            if s.column_count > 0 {
                fit.min(i64::from(s.column_count))
            } else {
                fit
            }
        }
    };
    let n = n.max(1);
    let w = ((ui + gi) / n - gi).max(0);
    (n as u32, clamp(w), g)
}

/// Whether box `bx` (in frame `fi`) lays out as a multi-column container.
fn applies(e: &Engine<'_>, fi: usize) -> bool {
    let Some(f) = e.frames.get(fi) else {
        return false;
    };
    let Some(b) = e.st.bx(f.bx) else { return false };
    let s = e.st.style_at(b.style);
    s.is_multicol()
        && f.own_bfc
        && matches!(b.kind, BoxKind::Block | BoxKind::Atomic)
        && matches!(
            s.display_inside,
            DisplayInside::Flow | DisplayInside::FlowRoot
        )
}

/// A block container starts (`flow::start_frame`): when it is a multi-column container,
/// lay its contents out at the column width.
pub(crate) fn start(e: &mut Engine<'_>, fi: usize) {
    if !applies(e, fi) {
        return;
    }
    let f = &e.frames[fi];
    let (count, cw, gap) = columns(e.st.style(f.bx), f.w);
    if count <= 1 {
        // One column: nothing to cut (overflow below the box, like a block).
        return;
    }
    let run = Run {
        fi,
        bx: f.bx,
        full_w: f.w,
        cw,
        gap,
        count,
        lines0: e.lines.len(),
    };
    e.multicol.push(run);
    e.frames[fi].w = cw;
}

/// Intrinsic `(min, max)` content widths of a multi-column container whose single-column
/// contents measure `v` (CSS Multi-column 1 §3.4 with the CSS Sizing 3 rules).
pub(crate) fn intrinsic(s: &LayoutStyle, v: (i32, i32)) -> (i32, i32) {
    if !s.is_multicol()
        || !matches!(
            s.display_inside,
            DisplayInside::Flow | DisplayInside::FlowRoot
        )
    {
        return v;
    }
    let g = match s.column_gap {
        Length::Auto => s.font.size.max(0),
        Length::Px(p) => p.max(0),
        _ => 0,
    };
    let (min, max) = v;
    let width = |c: i32| s.column_width.map_or(c, |w| w.max(c));
    if s.column_count > 0 {
        let n = i64::from(s.column_count.min(MAX_COLUMNS));
        let total = |c: i32| clamp(n * i64::from(c) + (n - 1) * i64::from(g));
        let min = match s.column_width {
            // A column width lets the container shrink to one column.
            Some(w) => min.min(w.max(0)).max(0),
            None => total(min),
        };
        (min, total(width(max)).max(min))
    } else {
        let min = s.column_width.map_or(min, |w| min.min(w.max(0)));
        (min, width(max).max(min))
    }
}

/// The container in frame `fi` is laid out (`flow::finish_size`, `content_h` its content
/// height as one column): cut it into columns and return the new content height.
pub(crate) fn finish(e: &mut Engine<'_>, fi: usize, content_h: i32) -> i32 {
    let Some(run) = e.multicol.last().copied() else {
        return content_h;
    };
    if run.fi != fi || e.frames.get(fi).is_none_or(|f| f.bx != run.bx) {
        return content_h;
    }
    e.multicol.pop();
    e.frames[fi].w = run.full_w;
    let h = split(e, fi, &run, content_h);
    e.lines.truncate(run.lines0);
    h
}

/// A piece of content that moves to one column as a whole.
struct Unit {
    /// Original parent fragment.
    parent: u32,
    /// Fragments, children of `parent`, in order.
    frags: Vec<u32>,
    /// Extent in container border-box coordinates.
    top: i32,
    bottom: i32,
    /// In-flow content (lines, blocks): breaks may not cut it.
    flow: bool,
}

/// A plain block that is sliced across the columns it crosses.
struct Slice {
    frag: u32,
    parent: u32,
    /// Border-box origin in container border-box coordinates.
    x: i32,
    y: i32,
    bottom: i32,
}

enum Item {
    Slice(usize),
    Unit(usize),
}

/// Whether fragment `c` is a plain in-flow block whose children can go to different
/// columns.
fn sliceable(e: &Engine<'_>, c: u32) -> bool {
    let Some(f) = e.frags.get(c as usize) else {
        return false;
    };
    if !matches!(f.kind, IKind::Box { .. }) || f.first == NONE || f.clip || f.bx == NONE {
        return false;
    }
    let Some(b) = e.st.bx(f.bx) else { return false };
    if !matches!(b.kind, BoxKind::Block | BoxKind::Anon) || b.placement != Placement::InFlow {
        return false;
    }
    let s = e.st.style_at(b.style);
    matches!(s.display, Display::Block | Display::ListItem)
        && matches!(s.display_inside, DisplayInside::Flow)
        && s.position == Position::Static
        && !s.clips()
        && s.opacity == 255
        && !s.transformed
        && !s.sticky
        && !s.is_multicol()
}

/// Whether fragment `c` is a float or an absolutely positioned box.
fn out_of_flow(e: &Engine<'_>, c: u32) -> bool {
    let Some(f) = e.frags.get(c as usize) else {
        return false;
    };
    f.bx != NONE
        && e.st
            .bx(f.bx)
            .is_some_and(|b| b.placement != Placement::InFlow)
}

/// Vertical extent of fragment `c` relative to its parent.
fn extent(e: &Engine<'_>, c: u32) -> (i32, i32) {
    let Some(f) = e.frags.get(c as usize) else {
        return (0, 0);
    };
    match f.kind {
        IKind::Text { .. } => (f.y, add(f.y, f.bottom.max(0))),
        _ => (f.y, add(f.y, f.h.max(0))),
    }
}

/// The point of fragment `c` that decides its line box.
fn anchor(e: &Engine<'_>, c: u32) -> i32 {
    let Some(f) = e.frags.get(c as usize) else {
        return 0;
    };
    match f.kind {
        IKind::Text { .. } => f.y,
        _ => add(f.y, f.h.max(0) / 2),
    }
}

/// The columns' start positions (container border-box y) when columns are `c` high, the
/// content running from `ct` to `end`, `breaks` the allowed break positions (sorted); at
/// most `limit` columns.
fn fill(ct: i32, end: i32, c: i32, breaks: &[i32], limit: usize) -> Vec<i32> {
    let mut starts = vec![ct];
    let mut s = ct;
    while sub(end, s) > c && starts.len() < limit {
        let lim = add(s, c);
        let i = breaks.partition_point(|&b| b <= lim);
        let b = match i.checked_sub(1).and_then(|k| breaks.get(k)) {
            Some(&b) if b > s => b,
            _ => {
                // Nothing fits: break at the first opportunity after the column start.
                let j = breaks.partition_point(|&b| b <= s);
                match breaks.get(j) {
                    // A break at or past the end would open an empty column.
                    Some(&b) if b < end => b,
                    _ => break,
                }
            }
        };
        starts.push(b);
        s = b;
    }
    starts
}

fn split(e: &mut Engine<'_>, fi: usize, run: &Run, content_h: i32) -> i32 {
    let st = e.st;
    let f = e.frames[fi].clone();
    let container = f.frag;
    let s = *st.style(f.bx);
    let ct = add(f.border.top, f.padding.top);

    // Line boxes of the fragments in this container.
    let mut lines: HashMap<u32, Vec<(i32, i32)>> = HashMap::new();
    for &(fr, top, bottom) in e.lines.get(run.lines0..).unwrap_or(&[]) {
        lines.entry(fr).or_default().push((top, bottom));
    }

    // 1. Units and slices, in document order.
    let mut units: Vec<Unit> = Vec::new();
    let mut slices: Vec<Slice> = Vec::new();
    let mut items: Vec<Item> = Vec::new();
    // (parent fragment, its origin, next child to look at)
    let first = e.frags.get(container as usize).map_or(NONE, |x| x.first);
    let mut stack: Vec<(u32, i32, i32, u32)> = vec![(container, 0, 0, first)];
    let mut guard = 0usize;
    let max_guard = e.frags.len().saturating_mul(2).saturating_add(16);
    while let Some(top) = stack.last_mut() {
        guard += 1;
        if guard > max_guard {
            return content_h;
        }
        let (p, ox, oy, c) = *top;
        if c == NONE {
            stack.pop();
            continue;
        }
        if let Some(ls) = lines.get(&p) {
            // Inline content: one unit per line box, floats and positioned boxes alone.
            let base = units.len();
            let mut line_unit: Vec<usize> = vec![usize::MAX; ls.len()];
            let mut k = c;
            let mut n = 0usize;
            while k != NONE && n <= e.frags.len() {
                let next = e.frags[k as usize].next;
                if out_of_flow(e, k) {
                    let (t, b) = extent(e, k);
                    items.push(Item::Unit(units.len()));
                    units.push(Unit {
                        parent: p,
                        frags: vec![k],
                        top: add(oy, t),
                        bottom: add(oy, b),
                        flow: false,
                    });
                } else {
                    let a = anchor(e, k);
                    let li = ls.partition_point(|l| l.0 <= a).saturating_sub(1);
                    let (lt, lb) = ls.get(li).copied().unwrap_or((0, 0));
                    match line_unit.get(li).copied() {
                        Some(u) if u != usize::MAX => units[u].frags.push(k),
                        _ => {
                            if let Some(slot) = line_unit.get_mut(li) {
                                *slot = units.len();
                            }
                            items.push(Item::Unit(units.len()));
                            units.push(Unit {
                                parent: p,
                                frags: vec![k],
                                top: add(oy, lt),
                                bottom: add(oy, lb),
                                flow: true,
                            });
                        }
                    }
                }
                k = next;
                n += 1;
            }
            debug_assert!(units.len() >= base);
            if let Some(top) = stack.last_mut() {
                top.3 = NONE;
            }
            continue;
        }
        let next = e.frags[c as usize].next;
        if let Some(top) = stack.last_mut() {
            top.3 = next;
        }
        if sliceable(e, c) {
            let cf = &e.frags[c as usize];
            let (x, y) = (add(ox, cf.x), add(oy, cf.y));
            items.push(Item::Slice(slices.len()));
            slices.push(Slice {
                frag: c,
                parent: p,
                x,
                y,
                bottom: add(y, cf.h.max(0)),
            });
            let first = cf.first;
            stack.push((c, x, y, first));
        } else {
            let (t, b) = extent(e, c);
            items.push(Item::Unit(units.len()));
            units.push(Unit {
                parent: p,
                frags: vec![c],
                top: add(oy, t),
                bottom: add(oy, b),
                flow: !out_of_flow(e, c),
            });
        }
    }
    if units.is_empty() {
        return content_h;
    }

    // 2. Break opportunities: before an in-flow unit that no earlier one straddles.
    let mut flow: Vec<(i32, i32)> = units
        .iter()
        .filter(|u| u.flow)
        .map(|u| (u.top, u.bottom))
        .collect();
    flow.sort_unstable();
    let mut breaks: Vec<i32> = Vec::new();
    let mut reach = i32::MIN;
    let mut i = 0usize;
    while i < flow.len() {
        let t = flow[i].0;
        if t > ct && reach <= t {
            breaks.push(t);
        }
        while i < flow.len() && flow[i].0 == t {
            reach = reach.max(flow[i].1);
            i += 1;
        }
    }
    let end = flow
        .iter()
        .map(|u| u.1)
        .fold(add(ct, content_h.max(0)), i32::max);
    let total = sub(end, ct).max(0);
    if total == 0 {
        return content_h;
    }

    // 3. Column height and breaks.
    let n = run.count as usize;
    let fixed = match (s.column_fill, f.spec_h) {
        (ColumnFill::Auto, Some(h)) => Some(h.max(1)),
        _ => None,
    };
    let starts = match fixed {
        Some(h) => fill(ct, end, h, &breaks, MAX_COLUMNS as usize),
        None => {
            let (mut lo, mut hi) = ((total / n as i32).max(1), total.max(1));
            let mut steps = 0;
            while lo < hi && steps < BALANCE_STEPS {
                steps += 1;
                let mid = lo + (hi - lo) / 2;
                if fill(ct, end, mid, &breaks, n + 1).len() <= n {
                    hi = mid;
                } else {
                    lo = mid + 1;
                }
            }
            match f.spec_h {
                // A height constrains balanced columns too; the rest overflows.
                Some(h) if h.max(1) < hi => fill(ct, end, h.max(1), &breaks, MAX_COLUMNS as usize),
                _ => fill(ct, end, hi, &breaks, n),
            }
        }
    };
    if starts.len() <= 1 {
        return content_h;
    }
    let ncols = starts.len();
    let col_end = |j: usize| starts.get(j + 1).copied().unwrap_or(MAX_COORD);
    let col_of = |y: i32| starts.partition_point(|&s| s <= y).saturating_sub(1);
    let pitch = i64::from(add(run.cw, run.gap));
    let dx = |j: usize| clamp(j as i64 * pitch);
    let dy = |j: usize| sub(starts.get(j).copied().unwrap_or(ct), ct);
    let used = (0..ncols)
        .map(|j| {
            let s0 = starts[j];
            sub(starts.get(j + 1).copied().unwrap_or(end), s0)
        })
        .max()
        .unwrap_or(total);

    // Slice copies: bound their number first.
    let mut copies = 0usize;
    for sl in &slices {
        let c0 = col_of(sl.y);
        let c1 = col_of(sub(sl.bottom, 1).max(sl.y));
        copies = copies.saturating_add(c1.saturating_sub(c0) + 1);
    }
    if copies > MAX_SLICES {
        return content_h;
    }

    // 4. Move. Unlink everything that gets a new place.
    let slice_of: HashMap<u32, usize> = slices
        .iter()
        .enumerate()
        .map(|(i, s)| (s.frag, i))
        .collect();
    {
        let fr = &mut e.frags[container as usize];
        fr.first = NONE;
        fr.last = NONE;
    }
    for sl in &slices {
        let fr = &mut e.frags[sl.frag as usize];
        fr.first = NONE;
        fr.last = NONE;
        fr.parent = NONE;
        fr.next = NONE;
    }
    for u in &units {
        for &k in &u.frags {
            let fr = &mut e.frags[k as usize];
            fr.parent = NONE;
            fr.next = NONE;
        }
    }
    // (slice, column) → (fragment, origin in the moved coordinates)
    let mut copy: HashMap<(usize, usize), (u32, i32, i32)> = HashMap::new();
    let mut used_original = vec![false; slices.len()];
    let mut made = 0usize;
    for it in &items {
        match *it {
            Item::Slice(si) => {
                let sl = &slices[si];
                let c0 = col_of(sl.y);
                let c1 = col_of(sub(sl.bottom, 1).max(sl.y));
                for (j, &s0) in starts.iter().enumerate().take(c1 + 1).skip(c0) {
                    slice_in(
                        e,
                        &slices,
                        &slice_of,
                        &mut copy,
                        &mut used_original,
                        &mut made,
                        container,
                        si,
                        j,
                        (s0, col_end(j)),
                        (dx(j), dy(j)),
                    );
                }
            }
            Item::Unit(ui) => {
                let u = &units[ui];
                let j = col_of(u.top).min(ncols - 1);
                let (pid, pax, pay, ox, oy) = if u.parent == container {
                    (container, 0, 0, 0, 0)
                } else if let Some(&si) = slice_of.get(&u.parent) {
                    let (pid, pax, pay) = slice_in(
                        e,
                        &slices,
                        &slice_of,
                        &mut copy,
                        &mut used_original,
                        &mut made,
                        container,
                        si,
                        j,
                        (starts[j], col_end(j)),
                        (dx(j), dy(j)),
                    );
                    (pid, pax, pay, slices[si].x, slices[si].y)
                } else {
                    (container, 0, 0, 0, 0)
                };
                let (mx, my) = (dx(j), dy(j));
                for &k in &u.frags {
                    let fr = &mut e.frags[k as usize];
                    let ax = add(add(ox, fr.x), mx);
                    let ay = sub(add(oy, fr.y), my);
                    fr.x = sub(ax, pax);
                    fr.y = sub(ay, pay);
                    e.attach(pid, k);
                }
            }
        }
    }
    used
}

/// The copy of slice `si` in column `j` (created, and attached to its parent's copy in that
/// column, on first use): its fragment and border-box origin in moved coordinates.
#[allow(clippy::too_many_arguments)]
fn slice_in(
    e: &mut Engine<'_>,
    slices: &[Slice],
    slice_of: &HashMap<u32, usize>,
    copy: &mut HashMap<(usize, usize), (u32, i32, i32)>,
    used_original: &mut [bool],
    made: &mut usize,
    container: u32,
    si: usize,
    j: usize,
    range: (i32, i32),
    shift: (i32, i32),
) -> (u32, i32, i32) {
    // Ancestors first (outermost last in `chain`), iteratively.
    let mut chain: Vec<usize> = Vec::new();
    let mut k = si;
    let mut guard = 0usize;
    loop {
        if copy.contains_key(&(k, j)) || guard > slices.len() {
            break;
        }
        chain.push(k);
        guard += 1;
        match slice_of.get(&slices[k].parent) {
            Some(&p) => k = p,
            None => break,
        }
    }
    let (s0, s1) = range;
    let (mx, my) = shift;
    while let Some(k) = chain.pop() {
        let sl = &slices[k];
        let (pid, pax, pay) = match slice_of.get(&sl.parent) {
            Some(&p) => copy.get(&(p, j)).copied().unwrap_or((container, 0, 0)),
            None => (container, 0, 0),
        };
        let top = sl.y.max(s0);
        let bottom = sl.bottom.min(s1).max(top);
        let ax = add(sl.x, mx);
        let ay = sub(top, my);
        let fid = if !used_original[k] {
            used_original[k] = true;
            sl.frag
        } else if *made >= MAX_SLICES {
            // Out of copies: the content joins the parent's copy.
            copy.insert((k, j), (pid, pax, pay));
            continue;
        } else {
            *made += 1;
            let src = e.frags[sl.frag as usize].clone();
            let id = e.new_frag(src.kind, src.node);
            let fr = &mut e.frags[id as usize];
            fr.bx = src.bx;
            fr.rel = src.rel;
            fr.border = src.border;
            fr.w = src.w;
            id
        };
        {
            let starts_here = sl.y >= s0;
            let ends_here = sl.bottom <= s1;
            let fr = &mut e.frags[fid as usize];
            fr.x = sub(ax, pax);
            fr.y = sub(ay, pay);
            fr.h = sub(bottom, top);
            fr.bottom = fr.h;
            if !starts_here {
                fr.border.top = 0;
            }
            if !ends_here {
                fr.border.bottom = 0;
            }
        }
        e.attach(pid, fid);
        copy.insert((k, j), (fid, ax, ay));
    }
    copy.get(&(si, j)).copied().unwrap_or((container, 0, 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn style(count: u32, width: Option<i32>, gap: Length) -> LayoutStyle {
        LayoutStyle {
            column_count: count,
            column_width: width,
            column_gap: gap,
            ..LayoutStyle::default()
        }
    }

    #[test]
    fn column_count_divides_the_width() {
        let s = style(3, None, Length::px(10));
        // (620 + 10) / 3 - 10 = 200
        assert_eq!(columns(&s, 620 * 64), (3, 200 * 64, 640));
    }

    #[test]
    fn column_width_fits_as_many_as_possible() {
        let s = style(0, Some(150 * 64), Length::px(10));
        // floor((620 + 10) / 160) = 3 columns of (630 / 3) - 10 = 200
        assert_eq!(columns(&s, 620 * 64), (3, 200 * 64, 640));
        // Narrower than one column: one column of the available width.
        assert_eq!(columns(&s, 100 * 64).0, 1);
        assert_eq!(columns(&s, 100 * 64).1, 100 * 64);
    }

    #[test]
    fn column_count_caps_column_width() {
        let s = style(2, Some(100 * 64), Length::px(0));
        assert_eq!(columns(&s, 600 * 64), (2, 300 * 64, 0));
    }

    #[test]
    fn normal_gap_is_one_em() {
        let s = style(2, None, Length::Auto);
        assert_eq!(columns(&s, 200 * 64).2, s.font.size);
    }

    #[test]
    fn degenerate_widths_stay_bounded() {
        let s = style(0, Some(0), Length::px(0));
        let (n, w, _) = columns(&s, MAX_COORD);
        assert_eq!(n, MAX_COLUMNS);
        assert!(w >= 0);
        let s = style(MAX_COLUMNS, None, Length::px(1 << 20));
        let (n, w, _) = columns(&s, 10);
        assert_eq!((n, w), (MAX_COLUMNS, 0));
    }

    #[test]
    fn fill_breaks_at_the_last_opportunity_that_fits() {
        // Lines of 10 from 0 to 100: breaks at 10, 20, ..., 90.
        let breaks: Vec<i32> = (1..10).map(|i| i * 10).collect();
        assert_eq!(fill(0, 100, 35, &breaks, 10), vec![0, 30, 60, 90]);
        // A column shorter than one line still advances.
        assert_eq!(fill(0, 30, 5, &breaks, 10), vec![0, 10, 20]);
        // The limit stops it.
        assert_eq!(fill(0, 100, 10, &breaks, 3).len(), 3);
    }

    #[test]
    fn intrinsic_sizes_multiply_by_the_count() {
        let s = style(3, None, Length::px(10));
        assert_eq!(intrinsic(&s, (64, 128)), (3 * 64 + 1280, 3 * 128 + 1280));
        let s = style(0, Some(640), Length::px(10));
        assert_eq!(intrinsic(&s, (1000, 128)), (640, 640));
    }
}
