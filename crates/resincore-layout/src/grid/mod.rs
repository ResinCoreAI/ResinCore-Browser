//! Grid layout, CSS Grid Layout 1 (modern-css design §4).
//!
//! `flow::Route::Grid` sends boxes whose `display_inside` is `Grid` here. The box tree gives a
//! grid container the same shape as a flex container: every in-flow child is blockified and
//! establishes its own formatting context, runs of text are anonymous items, and absolutely
//! positioned children sit in the child list.
//!
//! # No recursion
//!
//! As in `flex`, a grid container is a frame in phase [`Phase::Grid`]; its items are frames
//! pushed on the same stack, handed back through [`item_done`]. Per-container state lives in
//! [`GridData::stack`], innermost last.
//!
//! # The algorithm
//!
//! 1. Placement (§8.5): the explicit grid from `grid-template-*` (with `repeat()`, also
//!    `auto-fill` / `auto-fit` against the definite content width), named areas, line
//!    numbers (negative ones too) and spans; auto-placement row- or column-major, sparse or
//!    dense, over a bounded occupancy grid; implicit tracks from `grid-auto-*`.
//! 2. Column sizing (§11.4–§11.7) from the items' min-/max-content contributions: fixed
//!    bases, single-span contributions, spanning items spread evenly, maximize, flexible
//!    tracks (with the "treat as inflexible" iteration), stretched `auto` tracks.
//! 3. Each item is laid out once at its grid area's width (stretched, or fit-content) to
//!    find its height; rows are sized the same way from those heights.
//! 4. Stretched items take their area's height: an item whose layout can observe its height
//!    (`flex::reads_height`) is laid out again within the shared second-layout budget,
//!    otherwise its fragment is resized.
//! 5. `justify-content` / `align-content` place the tracks, `justify-self` / `align-self`
//!    (and auto margins) place each item in its area.
//!
//! # Known approximations
//!
//! - Spanning items spread their extra size evenly over the spanned intrinsic tracks
//!   (§11.5.1 prefers tracks with room below their growth limits first).
//! - Baseline alignment of items within a row is not done (`baseline` is `start`); the
//!   container's first baseline is that of its first item in the first row.
//! - Absolutely positioned children take the content-box start as their static position;
//!   grid-placement properties do not make the grid area their containing block.
//! - Subgrid and masonry are not supported. Named lines (`[name]`) are (layout-m5 design
//!   §2), but explicit `name-start` / `name-end` lines do not define an implicit named area
//!   for `grid-template-areas`' row and column counts.
//! - An item laid out again at its stretched height keeps the row sizes from its first
//!   layout.

pub(crate) mod spec;

use std::sync::Arc;

#[cfg(test)]
mod tests;

use crate::boxtree::{BoxKind, NONE, Placement, State};
use crate::flow::{AbsEntry, Engine, Frame, IKind, Phase, Waiting};
use crate::geom::{Edges, MAX_COORD, Margin, add, clamp, sub};
use crate::measure::{clamp_height, clamp_width, content_from_spec, edges, intrinsic, outer};
use crate::style::{
    AlignContent, AlignItems, Display, DisplayInside, JustifyContent, LayoutStyle, Length,
};
use spec::{GridLine, GridSpec, RepeatCount, TrackBreadth, TrackEntry, TrackSize};

/// Most tracks in one axis of the explicit grid (after `repeat()`).
const MAX_EXPLICIT: usize = 1000;
/// Line numbers and spans are clamped to this (the implicit grid stays bounded).
const MAX_LINE: i32 = 1000;
/// Most cells in the auto-placement occupancy grid.
const MAX_CELLS: usize = 1 << 22;

/// Grid state of one geometry pass (a field of `flow::Engine`).
#[derive(Debug, Default)]
pub(crate) struct GridData {
    /// Containers being laid out, innermost last.
    stack: Vec<Container>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Measure,
    Relayout,
}

#[derive(Clone, Debug)]
struct Item {
    bx: u32,
    style: LayoutStyle,
    margin: Edges,
    /// `auto` margins `[top, right, bottom, left]`.
    auto: [bool; 4],
    border: Edges,
    padding: Edges,
    /// Track ranges `[start, end)`.
    col: (usize, usize),
    row: (usize, usize),
    /// Inner width and definite inner height of the next layout, and its containing block
    /// height.
    w: i32,
    spec_h: Option<i32>,
    cb_h: Option<i32>,
    frag: u32,
    content_h: i32,
    first_baseline: Option<i32>,
    abs_from: usize,
    abs_to: usize,
    /// Final inner height.
    h: i32,
    relayout: bool,
    /// Margin-box position relative to the container's content box.
    x: i32,
    y: i32,
}

impl Item {
    fn pb_h(&self) -> i32 {
        add(self.padding.horizontal(), self.border.horizontal())
    }
    fn pb_v(&self) -> i32 {
        add(self.padding.vertical(), self.border.vertical())
    }
}

/// One track while sizing (§11.4).
#[derive(Clone, Copy, Debug)]
struct Track {
    size: TrackSize,
    base: i32,
    /// Growth limit; `None` is infinite.
    limit: Option<i32>,
    /// An empty `auto-fit` track (§7.2.3.2): size 0, no gaps.
    collapsed: bool,
    /// Offset of its start from the content-box start.
    pos: i32,
}

#[derive(Clone, Debug)]
struct Container {
    fi: usize,
    style: LayoutStyle,
    spec_h: Option<i32>,
    col_gap: i32,
    row_gap: i32,
    cols: Vec<Track>,
    rows: Vec<Track>,
    items: Vec<Item>,
    abs: Vec<u32>,
    stage: Stage,
    next: usize,
    cur: usize,
    inner_h: i32,
}

// ------------------------------------------------------------------ entry points

/// `true` when box `b` lays out its contents as a grid container.
pub(crate) fn is_grid_container(st: &State, b: u32) -> bool {
    let Some(lb) = st.bx(b) else { return false };
    let s = st.style_at(lb.style);
    lb.kind != BoxKind::Replaced
        && lb.ifc == NONE
        && s.display != Display::None
        && s.display_inside == DisplayInside::Grid
}

/// Lay out the contents of the grid container in frame `fi`; `false` (block flow) when the
/// box is not one.
pub(crate) fn layout(engine: &mut Engine<'_>, fi: usize) -> bool {
    let st = engine.st;
    let Some(f) = engine.frames.get(fi) else {
        return false;
    };
    let bx = f.bx;
    if !is_grid_container(st, bx) {
        return false;
    }
    crate::flex::ensure_deps(engine);
    let st = engine.st;
    let f = &engine.frames[fi];
    let s = *st.style(bx);
    let inner_w = f.w.max(0);
    let spec_h = f.spec_h.map(|h| h.max(0));
    let gap = |l: Length, base: Option<i32>| -> i32 {
        match l {
            Length::Auto => 0,
            l => l.resolve_opt(base).unwrap_or(0).max(0),
        }
    };
    let col_gap = gap(s.column_gap, Some(inner_w));
    let row_gap = gap(s.row_gap, spec_h);
    let default_spec = GridSpec::default();
    let spec = st
        .bx(bx)
        .and_then(|b| st.grid_at(b.style))
        .unwrap_or(&default_spec);
    let mut kids = Vec::new();
    let mut abs = Vec::new();
    collect(st, bx, &mut kids, &mut abs);
    let item_specs: Vec<(&GridLine, &GridLine, &GridLine, &GridLine)> =
        kids.iter().map(|&k| item_lines(st, k)).collect();
    let g = place_items(spec, &item_specs, Some(inner_w), spec_h, col_gap, row_gap);
    let mut items = Vec::with_capacity(kids.len());
    for (i, &k) in kids.iter().enumerate() {
        let ks = *st.style(k);
        let (col, row) = g.areas.get(i).copied().unwrap_or(((0, 1), (0, 1)));
        items.push(Item {
            bx: k,
            style: ks,
            margin: Edges::default(),
            auto: [
                ks.margin[0].is_auto(),
                ks.margin[1].is_auto(),
                ks.margin[2].is_auto(),
                ks.margin[3].is_auto(),
            ],
            border: Edges::default(),
            padding: Edges::default(),
            col,
            row,
            w: 0,
            spec_h: None,
            cb_h: None,
            frag: NONE,
            content_h: 0,
            first_baseline: None,
            abs_from: 0,
            abs_to: 0,
            h: 0,
            relayout: false,
            x: 0,
            y: 0,
        });
    }
    let mut c = Container {
        fi,
        style: s,
        spec_h,
        col_gap,
        row_gap,
        cols: tracks(&g.cols, &g.col_used, g.col_fit.as_slice()),
        rows: tracks(&g.rows, &g.row_used, g.row_fit.as_slice()),
        items,
        abs,
        stage: Stage::Measure,
        next: 0,
        cur: 0,
        inner_h: 0,
    };
    // Columns, from the items' width contributions.
    let contribs: Vec<Contrib> = c
        .items
        .iter()
        .map(|it| {
            let (lo, hi) = item_widths(engine, it.bx);
            Contrib {
                span: it.col,
                min: lo,
                max: hi,
            }
        })
        .collect();
    let stretch = matches!(
        s.justify_content,
        JustifyContent::Normal | JustifyContent::Stretch
    );
    size_tracks(
        &mut c.cols,
        &contribs,
        Some(inner_w),
        col_gap,
        stretch,
        None,
    );
    let free = sub(inner_w, total(&c.cols, col_gap));
    position(&mut c.cols, col_gap, content_dist(s.justify_content), free);
    // Item widths in their areas.
    for i in 0..c.items.len() {
        item_width(engine, &mut c, i);
    }
    engine.frames[fi].phase = Phase::Grid;
    engine.grid.stack.push(c);
    true
}

/// One step of the grid container in frame `fi` (phase [`Phase::Grid`]).
pub(crate) fn step(engine: &mut Engine<'_>, fi: usize) {
    let Some(mut c) = engine.grid.stack.pop() else {
        engine.frames[fi].phase = Phase::Finish;
        return;
    };
    if c.fi != fi {
        engine.grid.stack.push(c);
        engine.frames[fi].phase = Phase::Finish;
        return;
    }
    loop {
        match c.stage {
            Stage::Measure => {
                if c.next < c.items.len() {
                    let i = c.next;
                    c.next += 1;
                    push_item(engine, &mut c, i);
                    engine.grid.stack.push(c);
                    return;
                }
                size_rows(engine, &mut c);
                c.stage = Stage::Relayout;
                c.next = 0;
            }
            Stage::Relayout => {
                while c.next < c.items.len() && !c.items[c.next].relayout {
                    c.next += 1;
                }
                if c.next < c.items.len() {
                    let i = c.next;
                    c.next += 1;
                    discard_pass(engine, &c.items[i]);
                    push_item(engine, &mut c, i);
                    engine.grid.stack.push(c);
                    return;
                }
                place(engine, &mut c);
                return;
            }
        }
    }
}

/// `bx` is the grid item being laid out right now (its frame's `w` is the used width a table
/// item must take as its own).
pub(crate) fn is_sized_item(engine: &Engine<'_>, bx: u32) -> bool {
    engine
        .grid
        .stack
        .last()
        .and_then(|c| c.items.get(c.cur))
        .is_some_and(|it| it.bx == bx)
}

/// The item frame on top of the container in frame `pi` is finished (`flow::pop_frame`).
pub(crate) fn item_done(engine: &mut Engine<'_>, pi: usize, f: &Frame) {
    let abs_len = engine.abs.len();
    let Some(c) = engine.grid.stack.last_mut() else {
        return;
    };
    if c.fi != pi {
        return;
    }
    let Some(it) = c.items.get_mut(c.cur) else {
        return;
    };
    it.frag = f.frag;
    let bb_h = add(f.content_h, add(f.padding.vertical(), f.border.vertical()));
    it.content_h = sub(bb_h, it.pb_v()).max(0);
    it.first_baseline = f.first_baseline;
    it.abs_to = abs_len;
}

/// Content-box `(min-content, max-content)` widths of grid container `b`, or `None` when `b`
/// is not one. The items' own values must be in `cache` already.
pub(crate) fn intrinsic_content(
    st: &State,
    cache: &mut [Option<(i32, i32)>],
    b: u32,
) -> Option<(i32, i32)> {
    if !is_grid_container(st, b) {
        return None;
    }
    let s = *st.style(b);
    let gap = match s.column_gap {
        Length::Px(v) => v.max(0),
        _ => 0,
    };
    let default_spec = GridSpec::default();
    let spec = st
        .bx(b)
        .and_then(|x| st.grid_at(x.style))
        .unwrap_or(&default_spec);
    let mut kids = Vec::new();
    let mut abs = Vec::new();
    collect(st, b, &mut kids, &mut abs);
    let lines: Vec<_> = kids.iter().map(|&k| item_lines(st, k)).collect();
    let g = place_items(spec, &lines, None, None, gap, 0);
    let contribs: Vec<Contrib> = kids
        .iter()
        .enumerate()
        .map(|(i, &k)| {
            let (lo, hi) = outer(st, cache, k);
            Contrib {
                span: g.areas.get(i).map_or((0, 1), |a| a.0),
                min: lo,
                max: hi,
            }
        })
        .collect();
    let mut sizes = [0i32; 2];
    for (n, mode) in [true, false].into_iter().enumerate() {
        let mut t = tracks(&g.cols, &g.col_used, g.col_fit.as_slice());
        size_tracks(&mut t, &contribs, None, gap, false, Some(mode));
        sizes[n] = total(&t, gap);
    }
    Some((sizes[0].max(0), sizes[1].max(sizes[0]).max(0)))
}

// ------------------------------------------------------------------ placement

/// The grid items (in `order`-modified document order) and positioned children of `b`.
fn collect(st: &State, b: u32, items: &mut Vec<u32>, abs: &mut Vec<u32>) {
    let Some(lb) = st.bx(b) else { return };
    let mut k = lb.first_child;
    let mut guard = 0usize;
    while k != NONE && guard <= st.boxes.len() {
        guard += 1;
        let Some(kb) = st.bx(k) else { break };
        if matches!(kb.placement, Placement::Absolute | Placement::Fixed) {
            abs.push(k);
        } else if crate::flex::is_item(st, k) {
            items.push(k);
        }
        k = kb.next_sibling;
    }
    items.sort_by_key(|&k| st.style(k).order);
}

static AUTO_LINE: GridLine = GridLine::Auto;

/// `(row-start, row-end, column-start, column-end)` of item `k`.
fn item_lines(st: &State, k: u32) -> (&GridLine, &GridLine, &GridLine, &GridLine) {
    match st.bx(k).and_then(|b| st.grid_at(b.style)) {
        Some(g) => (&g.row[0], &g.row[1], &g.column[0], &g.column[1]),
        None => (&AUTO_LINE, &AUTO_LINE, &AUTO_LINE, &AUTO_LINE),
    }
}

/// The result of placement: track sizing functions of every track (implicit ones included)
/// and each item's `(columns, rows)` range.
#[derive(Debug, Default)]
struct Placed {
    cols: Vec<TrackSize>,
    rows: Vec<TrackSize>,
    /// Tracks from an `auto-fit` repetition (collapsed when empty).
    col_fit: Vec<bool>,
    row_fit: Vec<bool>,
    col_used: Vec<bool>,
    row_used: Vec<bool>,
    areas: Vec<Area>,
}

/// A grid area as `(columns, rows)` (or `(major, minor)` during placement) track ranges.
type Area = ((usize, usize), (usize, usize));

/// Most line names kept for one axis (copies made by `repeat()` count).
const MAX_LINE_NAMES: usize = 1 << 16;

/// The `repeat()` of a track list entry: count, sizes and (when named) the names of the
/// lines of one repetition.
fn repeat_of(e: &TrackEntry) -> Option<Repeat<'_>> {
    match e {
        TrackEntry::Repeat(n, ts) => Some((*n, ts, &[])),
        TrackEntry::NamedRepeat(n, ts, names) => Some((*n, ts, names)),
        _ => None,
    }
}

/// Explicit tracks of a track list: the expanded sizes, which come from `auto-fit`, and
/// the names of each of the `sizes.len() + 1` lines.
fn expand(list: &[TrackEntry], avail: Option<i32>, gap: i32) -> Expanded {
    let fixed = |b: TrackBreadth| match b {
        TrackBreadth::Length(l) => l.resolve_opt(avail),
        _ => None,
    };
    // `auto-fill` / `auto-fit` repetitions (§7.2.3.2): as many as fit, at least one.
    let mut reps = 1usize;
    let mut others = 0i32;
    let mut others_n = 0usize;
    for e in list {
        if let TrackEntry::Single(t) = e {
            others = add(others, fixed(t.max).or(fixed(t.min)).unwrap_or(0));
            others_n += 1;
        } else if let Some((RepeatCount::Count(n), ts, _)) = repeat_of(e) {
            for t in ts {
                let v = fixed(t.max).or(fixed(t.min)).unwrap_or(0);
                others = add(others, clamp(i64::from(v) * i64::from(n)));
            }
            others_n = others_n.saturating_add(ts.len().saturating_mul(usize::from(n)));
        }
    }
    for e in list {
        if let Some((RepeatCount::AutoFill | RepeatCount::AutoFit, ts, _)) = repeat_of(e) {
            let Some(avail) = avail else { break };
            let mut one = 0i32;
            let mut ok = !ts.is_empty();
            for t in ts {
                let v = match (fixed(t.min), fixed(t.max)) {
                    (Some(a), Some(b)) => b.max(a),
                    (None, Some(b)) => b,
                    (Some(a), None) => a,
                    (None, None) => {
                        ok = false;
                        0
                    }
                };
                one = add(one, v);
            }
            if !ok {
                break;
            }
            let k = ts.len() as i64;
            let per = i64::from(one) + k * i64::from(gap);
            let room =
                i64::from(avail) - i64::from(others) - i64::from(gap) * (others_n as i64 - 1);
            if per > 0 && room > 0 {
                reps = usize::try_from(room / per).unwrap_or(1).max(1);
            }
            reps = reps.min(MAX_EXPLICIT / ts.len().max(1)).max(1);
            break;
        }
    }
    let mut out = Vec::new();
    let mut fit = Vec::new();
    let mut names: Vec<Vec<Arc<str>>> = vec![Vec::new()];
    let mut named = 0usize;
    let mut name = |names: &mut Vec<Vec<Arc<str>>>, add: &[Arc<str>]| {
        if let Some(last) = names.last_mut() {
            for n in add {
                if named < MAX_LINE_NAMES {
                    named += 1;
                    last.push(n.clone());
                }
            }
        }
    };
    for e in list {
        match e {
            TrackEntry::Single(t) => {
                out.push(*t);
                fit.push(false);
                names.push(Vec::new());
            }
            TrackEntry::Names(n) => name(&mut names, n),
            TrackEntry::Repeat(..) | TrackEntry::NamedRepeat(..) => {
                let Some((count, ts, rn)) = repeat_of(e) else {
                    continue;
                };
                let (n, f) = match count {
                    RepeatCount::Count(n) => (usize::from(n), false),
                    RepeatCount::AutoFill => (reps, false),
                    RepeatCount::AutoFit => (reps, true),
                };
                'outer: for _ in 0..n {
                    for (i, t) in ts.iter().enumerate() {
                        if out.len() >= MAX_EXPLICIT {
                            break 'outer;
                        }
                        if let Some(v) = rn.get(i) {
                            name(&mut names, v);
                        }
                        out.push(*t);
                        fit.push(f);
                        names.push(Vec::new());
                    }
                    if let Some(v) = rn.get(ts.len()) {
                        name(&mut names, v);
                    }
                }
            }
        }
        if out.len() >= MAX_EXPLICIT {
            break;
        }
    }
    (out, fit, names)
}

/// A `repeat()`: count, sizes, names of the lines of one repetition (empty when unnamed).
type Repeat<'a> = (RepeatCount, &'a [TrackSize], &'a [Vec<Arc<str>>]);

/// Expanded explicit tracks: sizes, `auto-fit` flags, line names.
type Expanded = (Vec<TrackSize>, Vec<bool>, Vec<Vec<Arc<str>>>);

/// A placement in one axis before auto-placement: definite lines `[a, b)` (explicit-grid
/// line indices from 0, may be negative) or a span to auto-place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis {
    Lines(i32, i32),
    Auto(i32),
}

/// Resolve `start` / `end` against an explicit grid of `explicit` tracks, its areas
/// (`areas` gives an area's `[start, end)` in this axis) and its line names (`lines`, one
/// list per explicit line), CSS Grid 1 §8.3.
fn resolve_axis(
    start: &GridLine,
    end: &GridLine,
    explicit: i32,
    areas: &dyn Fn(&str) -> Option<(i32, i32)>,
    lines: &[Vec<Arc<str>>],
) -> Axis {
    // Lines named `name`: explicit names, and `area-start` / `area-end` of named areas.
    let positions = |name: &str| -> Vec<i32> {
        let mut v: Vec<i32> = lines
            .iter()
            .enumerate()
            .filter(|(_, ns)| ns.iter().any(|n| &**n == name))
            .map(|(i, _)| i as i32)
            .collect();
        if let Some((a, _)) = name.strip_suffix("-start").and_then(areas) {
            v.push(a);
        }
        if let Some((_, b)) = name.strip_suffix("-end").and_then(areas) {
            v.push(b);
        }
        v.sort_unstable();
        v.dedup();
        v
    };
    // The nth line named `name`; when there are not enough, every implicit line has the
    // name.
    let nth = |name: &str, n: i32| -> i32 {
        let p = positions(name);
        let m = p.len() as i32;
        let n = n.clamp(-MAX_LINE, MAX_LINE);
        if n > 0 {
            match p.get((n - 1) as usize) {
                Some(&v) => v,
                None => explicit + (n - m),
            }
        } else {
            let k = -n;
            if k <= m {
                p.get((m - k) as usize).copied().unwrap_or(0)
            } else {
                -(k - m)
            }
        }
    };
    let line = |l: &GridLine, is_start: bool| -> Option<i32> {
        match l {
            GridLine::Line(n) => {
                let n = (*n).clamp(-MAX_LINE, MAX_LINE);
                Some(if n > 0 { n - 1 } else { explicit + 1 + n })
            }
            GridLine::Area(name) => {
                let edge = if is_start { "-start" } else { "-end" };
                let edge = format!("{name}{edge}");
                if let Some(&first) = positions(&edge).first() {
                    return Some(first);
                }
                Some(nth(name, 1))
            }
            GridLine::Named(name, n) => Some(nth(name, *n)),
            _ => None,
        }
    };
    let span = |l: &GridLine| match l {
        GridLine::Span(n) => Some(i32::from(*n).clamp(1, MAX_LINE)),
        // A named span in an auto-placed axis spans one track (§8.3.1).
        GridLine::SpanNamed(..) => Some(1),
        _ => None,
    };
    // A named span from line `from`: the nth line of that name after it (`forward`) or
    // before it; past the named lines every implicit line counts.
    let named_span = |l: &GridLine, from: i32, forward: bool| -> Option<i32> {
        let GridLine::SpanNamed(name, n) = l else {
            return None;
        };
        let n = i32::from(*n).clamp(1, MAX_LINE);
        let p = positions(name);
        if forward {
            let after: Vec<i32> = p.into_iter().filter(|&v| v > from).collect();
            Some(match after.get((n - 1) as usize) {
                Some(&v) => v,
                None => from.max(explicit) + (n - after.len() as i32),
            })
        } else {
            let before: Vec<i32> = p.into_iter().filter(|&v| v < from).collect();
            let m = before.len() as i32;
            Some(if n <= m {
                before.get((m - n) as usize).copied().unwrap_or(from - 1)
            } else {
                from.min(0) - (n - m)
            })
        }
    };
    match (line(start, true), line(end, false)) {
        (Some(a), Some(b)) => {
            if a == b {
                Axis::Lines(a, a + 1)
            } else {
                Axis::Lines(a.min(b), a.max(b))
            }
        }
        (Some(a), None) => match named_span(end, a, true) {
            Some(b) => Axis::Lines(a, b.max(a + 1)),
            None => Axis::Lines(a, a + span(end).unwrap_or(1)),
        },
        (None, Some(b)) => match named_span(start, b, false) {
            Some(a) => Axis::Lines(a.min(b - 1), b),
            None => Axis::Lines(b - span(start).unwrap_or(1), b),
        },
        (None, None) => Axis::Auto(span(start).or(span(end)).unwrap_or(1)),
    }
}

/// Bounded occupancy grid for auto-placement, `minor` cells per major line.
struct Occupancy {
    minor: usize,
    cells: Vec<bool>,
    cap: usize,
}

impl Occupancy {
    fn new(minor: usize) -> Self {
        let minor = minor.max(1);
        Occupancy {
            minor,
            cells: Vec::new(),
            cap: (MAX_CELLS / minor).max(1),
        }
    }
    fn free(&self, major: (usize, usize), minor: (usize, usize)) -> bool {
        if minor.1 > self.minor {
            return false;
        }
        for r in major.0..major.1 {
            for c in minor.0..minor.1 {
                if self.cells.get(r * self.minor + c).copied().unwrap_or(false) {
                    return false;
                }
            }
        }
        true
    }
    fn mark(&mut self, major: (usize, usize), minor: (usize, usize)) {
        let end = major.1.min(self.cap);
        if self.cells.len() < end * self.minor {
            self.cells.resize(end * self.minor, false);
        }
        for r in major.0..end {
            for c in minor.0..minor.1.min(self.minor) {
                if let Some(x) = self.cells.get_mut(r * self.minor + c) {
                    *x = true;
                }
            }
        }
    }
}

/// Place the items (`lines` per item: row-start, row-end, column-start, column-end) on the
/// grid of `spec` (CSS Grid 1 §8.5).
fn place_items(
    spec: &GridSpec,
    lines: &[(&GridLine, &GridLine, &GridLine, &GridLine)],
    avail_w: Option<i32>,
    avail_h: Option<i32>,
    col_gap: i32,
    row_gap: i32,
) -> Placed {
    let (mut cols, col_fit, col_lines) = expand(&spec.columns, avail_w, col_gap);
    let (mut rows, row_fit, row_lines) = expand(&spec.rows, avail_h, row_gap);
    let areas = spec.areas.as_ref();
    let ex_c = cols.len().max(areas.map_or(0, |a| usize::from(a.columns))) as i32;
    let ex_r = rows.len().max(areas.map_or(0, |a| usize::from(a.rows))) as i32;
    let find = |name: &str, row: bool| -> Option<(i32, i32)> {
        let a = areas?;
        let (_, r) = a.areas.iter().find(|(n, _)| &**n == name)?;
        Some(if row {
            (i32::from(r[0]), i32::from(r[1]))
        } else {
            (i32::from(r[2]), i32::from(r[3]))
        })
    };
    let row_names = |n: &str| find(n, true);
    let col_names = |n: &str| find(n, false);
    let mut axes: Vec<(Axis, Axis)> = lines
        .iter()
        .map(|(rs, re, cs, ce)| {
            (
                resolve_axis(rs, re, ex_r, &row_names, &row_lines),
                resolve_axis(cs, ce, ex_c, &col_names, &col_lines),
            )
        })
        .collect();
    // Implicit tracks before the explicit grid: shift everything to start at 0.
    let lowest = |pick: fn(&(Axis, Axis)) -> Axis| {
        axes.iter()
            .filter_map(|a| match pick(a) {
                Axis::Lines(s, _) => Some(s),
                Axis::Auto(_) => None,
            })
            .min()
            .unwrap_or(0)
            .min(0)
    };
    let off_r = -lowest(|a| a.0);
    let off_c = -lowest(|a| a.1);
    for a in &mut axes {
        if let Axis::Lines(s, e) = &mut a.0 {
            *s += off_r;
            *e += off_r;
        }
        if let Axis::Lines(s, e) = &mut a.1 {
            *s += off_c;
            *e += off_c;
        }
    }
    // Major axis = the flow direction's (rows for `row`), minor = the other.
    let flip = spec.flow_column;
    let (ex_major, ex_minor, off_major, off_minor) = if flip {
        (ex_c, ex_r, off_c, off_r)
    } else {
        (ex_r, ex_c, off_r, off_c)
    };
    let get = |a: &(Axis, Axis)| if flip { (a.1, a.0) } else { (a.0, a.1) };
    let mut minor_n = (ex_minor + off_minor).max(1);
    for a in &axes {
        let (_, mi) = get(a);
        minor_n = minor_n.max(match mi {
            Axis::Lines(_, e) => e,
            Axis::Auto(n) => n,
        });
    }
    let minor_n = (minor_n.max(1) as usize).min(MAX_LINE as usize * 3);
    let mut occ = Occupancy::new(minor_n);
    let cap = occ.cap;
    let range = |s: i32, e: i32| -> (usize, usize) {
        let s = (s.max(0) as usize).min(cap.saturating_sub(1));
        (s, (e.max(0) as usize).max(s + 1))
    };
    let mut placed: Vec<Option<Area>> = vec![None; axes.len()];
    // 1. Definite in both axes.
    for (i, a) in axes.iter().enumerate() {
        if let (Axis::Lines(ms, me), Axis::Lines(ns, ne)) = get(a) {
            let (ma, na) = (range(ms, me), range(ns, ne));
            occ.mark(ma, na);
            placed[i] = Some((ma, na));
        }
    }
    // 2. Locked to a major line.
    let mut cursors: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    for (i, a) in axes.iter().enumerate() {
        if let (Axis::Lines(ms, me), Axis::Auto(span)) = get(a) {
            let ma = range(ms, me);
            let span = span.max(1) as usize;
            let start = if spec.dense {
                0
            } else {
                cursors.get(&ma.0).copied().unwrap_or(0)
            };
            let mut at = None;
            for c in start..=minor_n.saturating_sub(span) {
                if occ.free(ma, (c, c + span)) {
                    at = Some(c);
                    break;
                }
            }
            let c = at.unwrap_or(start.min(minor_n.saturating_sub(span)));
            let na = (c, c + span);
            occ.mark(ma, na);
            cursors.insert(ma.0, na.1);
            placed[i] = Some((ma, na));
        }
    }
    // 4. Everything else, with the auto-placement cursor.
    let (mut cur_major, mut cur_minor) = (0usize, 0usize);
    for (i, a) in axes.iter().enumerate() {
        if placed[i].is_some() {
            continue;
        }
        let (ma, mi) = get(a);
        let mspan = match ma {
            Axis::Auto(n) => n.max(1) as usize,
            Axis::Lines(..) => 1,
        };
        if spec.dense {
            cur_major = 0;
            cur_minor = 0;
        }
        let found = match mi {
            Axis::Lines(ns, ne) => {
                let na = range(ns, ne);
                if !spec.dense && na.0 < cur_minor {
                    cur_major += 1;
                }
                cur_minor = na.0;
                let mut r = cur_major;
                while r < cap && !occ.free((r, r + mspan), na) {
                    r += 1;
                }
                let r = r.min(cap.saturating_sub(1));
                cur_major = r;
                ((r, r + mspan), na)
            }
            Axis::Auto(nspan) => {
                let nspan = (nspan.max(1) as usize).min(minor_n);
                let mut r = cur_major;
                let mut c = cur_minor;
                loop {
                    if c + nspan > minor_n {
                        r += 1;
                        c = 0;
                    }
                    if r >= cap {
                        r = cap.saturating_sub(1);
                        break;
                    }
                    if occ.free((r, r + mspan), (c, c + nspan)) {
                        break;
                    }
                    c += 1;
                }
                cur_major = r;
                cur_minor = c + nspan;
                ((r, r + mspan), (c, c + nspan))
            }
        };
        occ.mark(found.0, found.1);
        placed[i] = Some(found);
    }
    // Back to (columns, rows), and the implicit tracks.
    let mut major_n = (ex_major + off_major).max(0) as usize;
    for p in placed.iter().flatten() {
        major_n = major_n.max(p.0.1);
    }
    let major_n = major_n.min(MAX_CELLS);
    let (n_rows, n_cols, off_r, off_c) = if flip {
        (minor_n, major_n, off_minor, off_major)
    } else {
        (major_n, minor_n, off_major, off_minor)
    };
    let areas_out: Vec<_> = placed
        .into_iter()
        .map(|p| {
            let (ma, na) = p.unwrap_or(((0, 1), (0, 1)));
            if flip { (ma, na) } else { (na, ma) }
        })
        .collect();
    let fill = |explicit: &mut Vec<TrackSize>,
                fit: Vec<bool>,
                n: usize,
                off: i32,
                ex: i32,
                auto: &[TrackSize]| {
        let off = off.max(0) as usize;
        let ex = ex.max(0) as usize;
        let auto = if auto.is_empty() {
            &[TrackSize::AUTO][..]
        } else {
            auto
        };
        let mut out = Vec::with_capacity(n);
        let mut f = Vec::with_capacity(n);
        for i in 0..n.max(off + ex) {
            if i < off {
                let k = off - 1 - i;
                out.push(auto[auto.len() - 1 - k % auto.len()]);
                f.push(false);
            } else if i - off < explicit.len() {
                out.push(explicit[i - off]);
                f.push(fit.get(i - off).copied().unwrap_or(false));
            } else if i - off < ex {
                // Explicit through `grid-template-areas` only.
                out.push(TrackSize::AUTO);
                f.push(false);
            } else {
                let j = i - off - ex;
                out.push(auto[j % auto.len()]);
                f.push(false);
            }
        }
        *explicit = out;
        f
    };
    let col_fit = fill(&mut cols, col_fit, n_cols, off_c, ex_c, &spec.auto_columns);
    let row_fit = fill(&mut rows, row_fit, n_rows, off_r, ex_r, &spec.auto_rows);
    let mut col_used = vec![false; cols.len()];
    let mut row_used = vec![false; rows.len()];
    for (c, r) in &areas_out {
        for x in col_used.get_mut(c.0..c.1).unwrap_or(&mut []) {
            *x = true;
        }
        for x in row_used.get_mut(r.0..r.1).unwrap_or(&mut []) {
            *x = true;
        }
    }
    Placed {
        cols,
        rows,
        col_fit,
        row_fit,
        col_used,
        row_used,
        areas: areas_out,
    }
}

fn tracks(sizes: &[TrackSize], used: &[bool], fit: &[bool]) -> Vec<Track> {
    sizes
        .iter()
        .enumerate()
        .map(|(i, &size)| Track {
            size,
            base: 0,
            limit: None,
            collapsed: fit.get(i).copied().unwrap_or(false)
                && !used.get(i).copied().unwrap_or(false),
            pos: 0,
        })
        .collect()
}

// ------------------------------------------------------------------ track sizing

/// An item's outer `(min, max)` contribution to the tracks `span` covers.
#[derive(Clone, Copy, Debug)]
struct Contrib {
    span: (usize, usize),
    min: i32,
    max: i32,
}

fn fr_of(b: TrackBreadth) -> Option<u32> {
    match b {
        TrackBreadth::Fr(f) => Some(f),
        _ => None,
    }
}

fn intrinsic_min(t: &Track) -> bool {
    matches!(
        t.size.min,
        TrackBreadth::Auto | TrackBreadth::MinContent | TrackBreadth::MaxContent
    )
}

/// Sum of the track sizes plus the gaps between the tracks that are not collapsed.
fn total(t: &[Track], gap: i32) -> i32 {
    let mut sum = 0i32;
    let mut n = 0i64;
    for x in t.iter().filter(|x| !x.collapsed) {
        sum = add(sum, x.base);
        n += 1;
    }
    add(sum, clamp(i64::from(gap) * (n - 1).max(0)))
}

/// Size of tracks `span` (with the gaps inside it) from their current bases.
fn span_size(t: &[Track], span: (usize, usize), gap: i32) -> i32 {
    total(t.get(span.0..span.1).unwrap_or(&[]), gap)
}

/// The track sizing algorithm for one axis (§11.4–§11.8). `avail` is the definite content
/// size (`None` when indefinite); `intrinsic` is `Some(min_content)` when sizing the
/// container under a min-/max-content constraint.
fn size_tracks(
    t: &mut [Track],
    contribs: &[Contrib],
    avail: Option<i32>,
    gap: i32,
    stretch: bool,
    intrinsic: Option<bool>,
) {
    let resolve = |b: TrackBreadth| match b {
        TrackBreadth::Length(l) => l.resolve_opt(avail),
        _ => None,
    };
    // §11.4 initialize.
    for x in t.iter_mut() {
        if x.collapsed {
            x.base = 0;
            x.limit = Some(0);
            continue;
        }
        x.base = resolve(x.size.min).unwrap_or(0).max(0);
        x.limit = match x.size.max {
            TrackBreadth::Length(l) => l.resolve_opt(avail).map(|v| v.max(x.base)),
            _ => None,
        };
        // A percentage against an indefinite size behaves as `auto`.
        if matches!(x.size.min, TrackBreadth::Length(_)) && resolve(x.size.min).is_none() {
            x.size.min = TrackBreadth::Auto;
        }
        if matches!(x.size.max, TrackBreadth::Length(_)) && x.limit.is_none() {
            x.size.max = TrackBreadth::Auto;
        }
    }
    let min_of = |c: &Contrib, auto_min: bool| -> i32 {
        if auto_min && intrinsic == Some(false) {
            c.max
        } else {
            c.min
        }
    };
    // §11.5: single-span items in non-flexible tracks, then spanning items by span size.
    let mut order: Vec<usize> = (0..contribs.len()).collect();
    order.sort_by_key(|&i| contribs[i].span.1.saturating_sub(contribs[i].span.0));
    for &i in &order {
        let c = contribs[i];
        let (a, b) = (c.span.0.min(t.len()), c.span.1.min(t.len()));
        if a >= b {
            continue;
        }
        let flex = t[a..b].iter().any(|x| fr_of(x.size.max).is_some());
        if b - a == 1 && !flex {
            let x = &mut t[a];
            if x.collapsed {
                continue;
            }
            match x.size.min {
                TrackBreadth::Auto => x.base = x.base.max(min_of(&c, true)),
                TrackBreadth::MinContent => x.base = x.base.max(c.min),
                TrackBreadth::MaxContent => x.base = x.base.max(c.max),
                _ => {}
            }
            let want = match x.size.max {
                TrackBreadth::MinContent => Some(c.min),
                TrackBreadth::MaxContent | TrackBreadth::Auto => Some(c.max),
                TrackBreadth::FitContent(l) => {
                    let cap = l.resolve_opt(avail).unwrap_or(c.max);
                    Some(c.min.max(c.max.min(cap)))
                }
                _ => None,
            };
            if let Some(w) = want {
                x.limit = Some(x.limit.map_or(w, |l| l.max(w)));
            }
            continue;
        }
        // Spread what the bases lack over the intrinsic-min tracks (flexible tracks only
        // take minimum contributions, §11.5 step 4).
        let have = span_size(t, (a, b), gap);
        let need = sub(min_of(&c, true), have);
        let grow: Vec<usize> = (a..b)
            .filter(|&k| !t[k].collapsed && intrinsic_min(&t[k]))
            .filter(|&k| !flex || fr_of(t[k].size.max).is_some())
            .collect();
        if need > 0 && !grow.is_empty() {
            let each = need / grow.len() as i32;
            let mut rest = need - each * grow.len() as i32;
            for &k in &grow {
                let extra = each + i32::from(rest > 0);
                rest -= i32::from(rest > 0);
                t[k].base = add(t[k].base, extra);
            }
        }
        if !flex {
            let have: i32 = (a..b)
                .filter(|&k| !t[k].collapsed)
                .fold(0, |s, k| add(s, t[k].limit.unwrap_or(t[k].base)));
            let have = add(have, clamp(i64::from(gap) * (b - a - 1) as i64));
            let need = sub(c.max, have);
            let grow: Vec<usize> = (a..b)
                .filter(|&k| {
                    !t[k].collapsed
                        && matches!(
                            t[k].size.max,
                            TrackBreadth::Auto
                                | TrackBreadth::MaxContent
                                | TrackBreadth::FitContent(_)
                        )
                })
                .collect();
            if need > 0 && !grow.is_empty() {
                let each = need / grow.len() as i32;
                for &k in &grow {
                    let l = t[k].limit.unwrap_or(t[k].base);
                    t[k].limit = Some(add(l, each));
                }
            }
        }
    }
    for x in t.iter_mut() {
        let l = x.limit.unwrap_or(x.base);
        x.limit = Some(l.max(x.base));
    }
    // §11.6 maximize.
    let non_flex: Vec<usize> = (0..t.len())
        .filter(|&k| !t[k].collapsed && fr_of(t[k].size.max).is_none())
        .collect();
    match (intrinsic, avail) {
        (Some(false), _) => {
            for &k in &non_flex {
                t[k].base = t[k].limit.unwrap_or(t[k].base);
            }
        }
        (None, Some(av)) => {
            let mut free = sub(av, total(t, gap));
            let mut open: Vec<usize> = non_flex
                .iter()
                .copied()
                .filter(|&k| t[k].limit.unwrap_or(0) > t[k].base)
                .collect();
            let mut guard = 0;
            while free > 0 && !open.is_empty() && guard < 64 {
                guard += 1;
                let each = (free / open.len() as i32).max(1);
                open.retain(|&k| {
                    let room = sub(t[k].limit.unwrap_or(0), t[k].base);
                    let d = each.min(room).min(free);
                    t[k].base = add(t[k].base, d);
                    free = sub(free, d);
                    t[k].limit.unwrap_or(0) > t[k].base
                });
            }
        }
        _ => {}
    }
    // §11.7 flexible tracks.
    let flex: Vec<usize> = (0..t.len())
        .filter(|&k| !t[k].collapsed && fr_of(t[k].size.max).is_some())
        .collect();
    if !flex.is_empty() {
        let fr = |k: usize, t: &[Track]| i64::from(fr_of(t[k].size.max).unwrap_or(0));
        // px per 1fr, in 1/64 px.
        let per_fr: i64 = match (intrinsic, avail) {
            (None, Some(av)) => {
                let mut inflexible = vec![false; t.len()];
                let mut result = 0i64;
                for _ in 0..=flex.len() {
                    let mut left = i64::from(av)
                        - i64::from(gap)
                            * (t.iter().filter(|x| !x.collapsed).count() as i64 - 1).max(0);
                    let mut sum = 0i64;
                    for (k, x) in t.iter().enumerate() {
                        if x.collapsed {
                            continue;
                        }
                        if fr_of(x.size.max).is_some() && !inflexible[k] {
                            sum += fr(k, t);
                        } else {
                            left -= i64::from(x.base);
                        }
                    }
                    let per = if left <= 0 {
                        0
                    } else {
                        left * 1024 / sum.max(1024)
                    };
                    let mut again = false;
                    for &k in &flex {
                        if !inflexible[k] && per * fr(k, t) / 1024 < i64::from(t[k].base) {
                            inflexible[k] = true;
                            again = true;
                        }
                    }
                    result = per;
                    if !again {
                        break;
                    }
                }
                result
            }
            (Some(true), _) => 0,
            _ => {
                // Indefinite (§11.7.1): the largest of each flexible track's base per fr and
                // each item's need per fr.
                let mut per = 0i64;
                for &k in &flex {
                    let f = fr(k, t);
                    let b = i64::from(t[k].base);
                    per = per.max(if f > 1024 { b * 1024 / f } else { b });
                }
                for c in contribs {
                    let (a, b) = (c.span.0.min(t.len()), c.span.1.min(t.len()));
                    let sum: i64 = (a..b).filter(|k| flex.contains(k)).map(|k| fr(k, t)).sum();
                    if sum == 0 {
                        continue;
                    }
                    let fixed: i64 = (a..b)
                        .filter(|k| !flex.contains(k) && !t[*k].collapsed)
                        .map(|k| i64::from(t[k].base))
                        .sum::<i64>()
                        + i64::from(gap) * (b - a - 1) as i64;
                    let need = i64::from(c.max) - fixed;
                    if need > 0 {
                        per = per.max(need * 1024 / sum.max(1024));
                    }
                }
                per
            }
        };
        for &k in &flex {
            let v = clamp(per_fr * fr(k, t) / 1024);
            t[k].base = t[k].base.max(v);
        }
    }
    // §11.8 stretch `auto` tracks.
    if stretch && intrinsic.is_none() {
        if let Some(av) = avail {
            stretch_auto_tracks(t, av, gap);
        }
    }
}

/// §11.8: grow the `auto` tracks equally into the free space left in `avail`.
fn stretch_auto_tracks(t: &mut [Track], avail: i32, gap: i32) {
    let free = sub(avail, total(t, gap));
    let autos: Vec<usize> = (0..t.len())
        .filter(|&k| !t[k].collapsed && t[k].size.max == TrackBreadth::Auto)
        .collect();
    if free > 0 && !autos.is_empty() {
        let each = free / autos.len() as i32;
        for &k in &autos {
            t[k].base = add(t[k].base, each);
        }
    }
}

/// How `justify-content` / `align-content` spread free space over the tracks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dist {
    Start,
    End,
    Center,
    Between,
    Around,
    Evenly,
}

fn content_dist(j: JustifyContent) -> Dist {
    match j {
        JustifyContent::FlexEnd | JustifyContent::End | JustifyContent::Right => Dist::End,
        JustifyContent::Center => Dist::Center,
        JustifyContent::SpaceBetween => Dist::Between,
        JustifyContent::SpaceAround => Dist::Around,
        JustifyContent::SpaceEvenly => Dist::Evenly,
        _ => Dist::Start,
    }
}

fn align_dist(a: AlignContent) -> Dist {
    match a {
        AlignContent::FlexEnd | AlignContent::End => Dist::End,
        AlignContent::Center => Dist::Center,
        AlignContent::SpaceBetween => Dist::Between,
        AlignContent::SpaceAround => Dist::Around,
        AlignContent::SpaceEvenly => Dist::Evenly,
        _ => Dist::Start,
    }
}

/// Track offsets, with `free` space distributed as `how` says.
fn position(t: &mut [Track], gap: i32, how: Dist, free: i32) {
    let n = t.iter().filter(|x| !x.collapsed).count() as i32;
    let (start, between) = match how {
        Dist::Start => (0, 0),
        Dist::End => (free, 0),
        Dist::Center => (free / 2, 0),
        _ if free <= 0 || n == 0 => (0, 0),
        Dist::Between => (0, if n > 1 { free / (n - 1) } else { 0 }),
        Dist::Around => (free / n / 2, free / n),
        Dist::Evenly => (free / (n + 1), free / (n + 1)),
    };
    let mut pos = start;
    let mut first = true;
    for x in t.iter_mut() {
        if x.collapsed {
            x.pos = pos;
            continue;
        }
        if !first {
            pos = add(add(pos, gap), between);
        }
        first = false;
        x.pos = pos;
        pos = add(pos, x.base);
    }
}

/// Start offset and size of tracks `span`.
fn area(t: &[Track], span: (usize, usize), gap: i32) -> (i32, i32) {
    let Some(first) = t.get(span.0) else {
        return (t.last().map_or(0, |x| add(x.pos, x.base)), 0);
    };
    (first.pos, span_size(t, span, gap))
}

// ------------------------------------------------------------------ items

/// Content-box min-/max-content widths of an item as a margin-box contribution.
fn item_widths(engine: &mut Engine<'_>, bx: u32) -> (i32, i32) {
    outer(engine.st, engine.cache, bx)
}

/// `justify-self` / `align-self` of an item, `normal` resolved.
fn self_align(v: AlignItems, replaced: bool) -> AlignItems {
    match v {
        AlignItems::Normal if replaced => AlignItems::Start,
        AlignItems::Normal => AlignItems::Stretch,
        AlignItems::Baseline | AlignItems::LastBaseline => AlignItems::Start,
        v => v,
    }
}

fn is_replaced(st: &State, bx: u32) -> bool {
    st.bx(bx).is_some_and(|b| b.kind == BoxKind::Replaced)
}

/// The width item `i` is laid out at (its grid area's width, stretched or fit-content).
fn item_width(engine: &mut Engine<'_>, c: &mut Container, i: usize) {
    let st = engine.st;
    let (_, area_w) = area(&c.cols, c.items[i].col, c.col_gap);
    let s = c.items[i].style;
    let e = edges(&s, area_w);
    let bx = c.items[i].bx;
    let replaced = is_replaced(st, bx);
    let pb = add(e.padding.horizontal(), e.border.horizontal());
    let avail = sub(sub(area_w, e.margin.horizontal()), pb).max(0);
    let align = self_align(s.justify_self.unwrap_or(c.style.justify_items), replaced);
    let auto_m = s.margin[1].is_auto() || s.margin[3].is_auto();
    let w = if let Some(v) = s.width.resolve(area_w) {
        content_from_spec(&s, v, pb)
    } else if replaced {
        crate::replaced::used_width(st, bx, area_w).unwrap_or(avail)
    } else if align == AlignItems::Stretch && !auto_m {
        avail
    } else {
        let (lo, hi) = intrinsic(st, engine.cache, bx);
        avail.min(hi).max(lo)
    };
    let w = clamp_width(&s, w, Some(area_w), pb);
    let it = &mut c.items[i];
    it.margin = e.margin;
    it.border = e.border;
    it.padding = e.padding;
    it.w = w;
    it.spec_h = s
        .height
        .resolve_opt(None)
        .map(|v| clamp_height(&s, content_from_spec(&s, v, it.pb_v()), None, it.pb_v()));
}

/// Positioned boxes queued by an item's previous layout belong to dropped fragments.
fn discard_pass(engine: &mut Engine<'_>, it: &Item) {
    for e in engine
        .abs
        .get_mut(it.abs_from..it.abs_to)
        .unwrap_or(&mut [])
    {
        e.done = true;
    }
}

/// Push the frame that lays out item `i` at its `w` / `spec_h`.
fn push_item(engine: &mut Engine<'_>, c: &mut Container, i: usize) {
    let st = engine.st;
    let (_, area_w) = area(&c.cols, c.items[i].col, c.col_gap);
    let it = &mut c.items[i];
    let Some(b) = st.bx(it.bx) else { return };
    it.abs_from = engine.abs.len();
    it.abs_to = it.abs_from;
    let frag = engine.new_frag(IKind::Box { style: b.style }, b.node);
    {
        let fr = &mut engine.frags[frag as usize];
        fr.bx = it.bx;
        fr.w = add(it.w, it.pb_h());
        fr.border = it.border;
        fr.clip = it.style.clips();
    }
    it.frag = frag;
    c.cur = i;
    let cb_h = it.cb_h;
    let spec_h = it.spec_h.or_else(|| {
        (b.kind == BoxKind::Replaced && it.style.height.is_auto())
            .then(|| crate::replaced::used_height(st, it.bx, it.w.max(0)))
            .flatten()
            .or_else(|| crate::flow::ratio_height(st, it.bx, it.w.max(0), it.pb_v()))
            .map(|h| clamp_height(&it.style, h, cb_h, it.pb_v()))
    });
    engine.frames[c.fi].waiting = Waiting::Grid;
    engine.frames.push(Frame {
        bx: it.bx,
        frag,
        bfc: 0,
        own_bfc: true,
        bfc_x: 0,
        bfc_y: 0,
        border_top_bfc: -add(it.border.top, it.padding.top),
        cb_w: area_w,
        cb_h,
        w: it.w.max(0),
        spec_h: spec_h.map(|h| h.max(0)),
        margin: it.margin,
        border: it.border,
        padding: it.padding,
        cursor: 0,
        pending: Margin::default(),
        has_content: false,
        top_adj: false,
        next_child: NONE,
        next_item: 0,
        phase: Phase::Start,
        waiting: Waiting::None,
        first_baseline: None,
        last_baseline: None,
        content_h: 0,
        escaped_bottom: Margin::default(),
        abs_next: 0,
    });
}

/// Outer height of item `it` as laid out.
fn outer_h(it: &Item) -> i32 {
    add(add(it.content_h, it.pb_v()), it.margin.vertical())
}

/// Rows from the items' heights, then each item's final height (and whether it is laid out
/// again).
fn size_rows(engine: &mut Engine<'_>, c: &mut Container) {
    let contribs: Vec<Contrib> = c
        .items
        .iter()
        .map(|it| {
            let h = outer_h(it);
            Contrib {
                span: it.row,
                min: h,
                max: h,
            }
        })
        .collect();
    let stretch = matches!(
        c.style.align_content,
        AlignContent::Normal | AlignContent::Stretch
    );
    size_tracks(&mut c.rows, &contribs, c.spec_h, c.row_gap, stretch, None);
    if stretch && c.spec_h.is_none() {
        // §11.8: with an indefinite height, a definite `min-height` gives the free space the
        // `auto` rows stretch into (a `min-height: 42px` grid button centres its items).
        if let Some(f) = engine.frames.get(c.fi) {
            let pb_v = add(f.padding.vertical(), f.border.vertical());
            let min_h = clamp_height(&c.style, 0, f.cb_h, pb_v);
            if min_h > 0 {
                stretch_auto_tracks(&mut c.rows, min_h, c.row_gap);
            }
        }
    }
    let used = total(&c.rows, c.row_gap);
    c.inner_h = c.spec_h.unwrap_or(used);
    let free = sub(c.inner_h, used);
    position(
        &mut c.rows,
        c.row_gap,
        align_dist(c.style.align_content),
        free,
    );
    let st = engine.st;
    for i in 0..c.items.len() {
        let (_, area_h) = area(&c.rows, c.items[i].row, c.row_gap);
        let it = &c.items[i];
        let s = it.style;
        let replaced = is_replaced(st, it.bx);
        let align = self_align(s.align_self.unwrap_or(c.style.align_items), replaced);
        let auto_m = it.auto[0] || it.auto[2];
        let pb = it.pb_v();
        let h = if s.height.is_auto() && align == AlignItems::Stretch && !auto_m {
            let v = sub(sub(area_h, it.margin.vertical()), pb).max(0);
            clamp_height(&s, v, Some(area_h), pb)
        } else if let Some(v) = s.height.resolve_opt(Some(area_h)) {
            clamp_height(&s, content_from_spec(&s, v, pb), Some(area_h), pb)
        } else {
            clamp_height(&s, it.content_h, Some(area_h), pb)
        };
        let pct = |l: Length| matches!(l, Length::Percent(_) | Length::Calc(..));
        let needs = h != it.content_h || pct(s.height) || pct(s.min_height) || pct(s.max_height);
        let reads = crate::flex::reads_height(engine, it.bx, h < it.content_h);
        let bx = it.bx;
        let relayout = needs && reads && crate::flex::may_relayout(engine, bx);
        let it = &mut c.items[i];
        it.h = h;
        if relayout {
            it.relayout = true;
            it.spec_h = Some(h);
            it.cb_h = Some(area_h);
        }
    }
}

/// Final sizes, positions and fragments; finishes the container's frame.
fn place(engine: &mut Engine<'_>, c: &mut Container) {
    let st = engine.st;
    let f = &engine.frames[c.fi];
    let (cx, cy) = (
        add(f.border.left, f.padding.left),
        add(f.border.top, f.padding.top),
    );
    let parent = f.frag;
    for it in &mut c.items {
        let (ax, aw) = area(&c.cols, it.col, c.col_gap);
        let (ay, ah) = area(&c.rows, it.row, c.row_gap);
        let bw = add(it.w, it.pb_h());
        let bh = add(it.h, it.pb_v());
        if let Some(fr) = engine.frags.get_mut(it.frag as usize) {
            fr.h = bh;
            fr.bottom = fr.bottom.max(bh);
        }
        if let Some((r, _)) = engine.ext.replaced.get_mut(&it.frag) {
            r.width = it.w.max(0);
            r.height = it.h.max(0);
        }
        let replaced = is_replaced(st, it.bx);
        let offset = |free: i32, align: AlignItems, a_start: bool, a_end: bool| -> i32 {
            if a_start || a_end {
                if free <= 0 {
                    return 0;
                }
                return match (a_start, a_end) {
                    (true, true) => free / 2,
                    (true, false) => free,
                    _ => 0,
                };
            }
            match align {
                AlignItems::Center => free / 2,
                AlignItems::End | AlignItems::FlexEnd | AlignItems::SelfEnd => free,
                _ => 0,
            }
        };
        let jx = self_align(
            it.style.justify_self.unwrap_or(c.style.justify_items),
            replaced,
        );
        let ay_ = self_align(it.style.align_self.unwrap_or(c.style.align_items), replaced);
        let free_x = sub(aw, add(bw, it.margin.horizontal()));
        let free_y = sub(ah, add(bh, it.margin.vertical()));
        it.x = add(ax, offset(free_x, jx, it.auto[3], it.auto[1]));
        it.y = add(ay, offset(free_y, ay_, it.auto[0], it.auto[2]));
        if let Some(fr) = engine.frags.get_mut(it.frag as usize) {
            fr.x = add(add(cx, it.x), it.margin.left);
            fr.y = add(add(cy, it.y), it.margin.top);
        }
    }
    // Fragments in `order`-modified document order (paint order).
    for it in &c.items {
        engine.attach(parent, it.frag);
    }
    for &a in &c.abs {
        let cb = st.bx(a).map_or(0, |b| b.cb);
        engine.abs.push(AbsEntry {
            bx: a,
            cb,
            static_frag: parent,
            sx: cx,
            sy: cy,
            done: false,
        });
        let idx = (engine.abs.len() - 1) as u32;
        engine.abs_by_cb.entry(cb).or_default().push(idx);
    }
    // First baseline: the first item (in grid order) of the first row that has one.
    let first = c
        .items
        .iter()
        .filter(|it| it.row.0 == c.items.iter().map(|x| x.row.0).min().unwrap_or(0))
        .min_by_key(|it| it.col.0)
        .map(|it| {
            let top = add(it.margin.top, add(it.border.top, it.padding.top));
            match it.first_baseline {
                Some(b) => add(it.y, add(top, b)),
                None => add(it.y, add(it.margin.top, add(it.h, it.pb_v()))),
            }
        });
    let fr = &mut engine.frames[c.fi];
    fr.cursor = c.inner_h.min(MAX_COORD);
    fr.pending = Margin::default();
    fr.first_baseline = first;
    fr.last_baseline = first;
    fr.phase = Phase::Finish;
}
