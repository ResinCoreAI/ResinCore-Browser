//! Flexbox, CSS Flexible Box Layout Level 1 (phase-3 design §6.1, WP-L2).
//!
//! WP-L0 routes boxes whose `display_inside` is `Flex` here (see `flow::Route`). The box tree
//! already has the shape flex layout needs: every child of a flex container is blockified and
//! establishes its own formatting context, each run of inline content is an anonymous block,
//! `float` is ignored, and absolutely positioned children sit in the child list.
//!
//! # No recursion
//!
//! A flex container is a frame of the geometry pass (`flow::Engine`) in phase
//! [`Phase::Flex`]. Its items are laid out as frames pushed on the same explicit stack: the
//! container pushes one item, the item (and everything inside it, flex containers included)
//! runs to completion, `flow` hands the finished frame back through [`item_done`], and the
//! container takes its next step. The per-container state lives in [`FlexData::stack`], one
//! entry per container being laid out, innermost last.
//!
//! # The algorithm (CSS Flexbox 1 §9)
//!
//! 1. Items in `order`-modified document order (§5.4).
//! 2. Row containers: flex base sizes from `flex-basis`, `width` or the max-content width
//!    (no layout needed), lines, flexible lengths, then each item is laid out once at its
//!    used width to find its height. Column containers: each item is laid out at its
//!    used width (stretched or fit-content) to find its content height, which gives the base
//!    sizes; then lines and flexible lengths.
//! 3. Line cross sizes (with baseline alignment), the container's cross size, `align-content`,
//!    stretched items. In a row, `visibility: collapse` items then become struts (§9.4 step
//!    9): zero main size, their first-round line cross size as a floor for their line; the
//!    lines are built and flexed again and items whose width changed are laid out again.
//! 4. An item whose final size differs from the size it was laid out at is laid out again
//!    only when something inside it can observe the change (percentage heights, flex
//!    containers, positioned boxes); otherwise its fragment is resized. Second layouts are
//!    budgeted ([`FlexData::extra`]), so nested flex containers cost at most a constant factor.
//! 5. Main-axis alignment (auto margins, `justify-content`), cross-axis alignment (auto
//!    margins, `align-self`), fragments placed and attached in `order`.
//!
//! # Known approximations
//!
//! - Absolutely positioned children get the static position of a sole flex item (§4.1)
//!   only in the axes where their size is a fixed length; elsewhere the content-box start
//!   (the size is known only after `positioned` lays the box out, and `AbsEntry` carries a
//!   point, see the WP-L2 report).
//! - Intrinsic sizes (`intrinsic.rs`) follow §9.9.1 for rows; a column's max-content
//!   width breaks lines only at a fixed `height` / `max-height` and with fixed item heights.
//! - Replaced items use their natural size and ratio; non-replaced items with
//!   `aspect-ratio` transfer a known cross size into the main axis, but a transferred max
//!   size does not limit the main size (csswg-drafts issue 10997).
//! - `visibility: collapse` is handled in row containers only (a column item is `hidden`);
//!   an item laid out again at its post-collapse width keeps its first-round height for the
//!   line cross size.
//! - Percentages inside an item flexed in a container without a definite main size resolve
//!   against the flexed size (§9.8 says they are indefinite there).
//! - Min-content contributions of items are computed without the item's definite height,
//!   so descendants with percentage heights count at their natural size.
//! - `last baseline` aligns last baselines but the container exports first baselines only
//!   for inline-level containers.

mod algo;
mod intrinsic;
#[cfg(test)]
mod tests;

pub(crate) use intrinsic::{intrinsic_content, is_flex_container, is_item};

use crate::boxtree::{BoxKind, ItemKind, NONE, Placement, State};
use crate::flow::{AbsEntry, Engine, Frame, IKind, Phase, Waiting};
use crate::geom::{Edges, MAX_COORD, Margin, add, sub};
use crate::measure::{clamp_height, clamp_width, content_from_spec, edges, intrinsic};
use crate::style::{
    AlignContent, AlignItems, DisplayInside, FlexBasis, FlexDirection, FlexWrap, JustifyContent,
    LayoutStyle, Length, OverflowAxis, Visibility,
};
use algo::{Distribute, Flexible};

/// Flex state of one geometry pass (a field of `flow::Engine`).
#[derive(Debug, Default)]
pub(crate) struct FlexData {
    /// Containers being laid out, innermost last.
    stack: Vec<Container>,
    /// Per box: its layout can observe its own definite height (computed on first use).
    dep: Vec<bool>,
    /// Per box: boxes in its subtree.
    size: Vec<u32>,
    /// Boxes laid out a second time by flex containers in this pass (budget, see the module
    /// docs).
    extra: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// Laying out every item once.
    Measure,
    /// Laying out again the items flagged `relayout`.
    Relayout,
}

#[derive(Clone, Debug)]
struct Item {
    bx: u32,
    style: LayoutStyle,
    /// Margins with `auto` as 0, and which margins are `auto` (`[top, right, bottom, left]`).
    margin: Edges,
    auto: [bool; 4],
    border: Edges,
    padding: Edges,
    /// Main-axis flexing (inner sizes).
    base: i32,
    hypo: i32,
    min_main: i32,
    max_main: i32,
    main: i32,
    /// Inner width and definite inner height of the next layout.
    w: i32,
    spec_h: Option<i32>,
    /// Result of the last layout.
    frag: u32,
    content_h: i32,
    laid_w: i32,
    first_baseline: Option<i32>,
    last_baseline: Option<i32>,
    /// `engine.abs` entries queued by the last layout.
    abs_from: usize,
    abs_to: usize,
    /// Final inner cross size, and whether the item is laid out again.
    cross: i32,
    relayout: bool,
    /// Margin-box position relative to the container's content box.
    x: i32,
    y: i32,
    /// A `visibility: collapse` item after the first round of §9.4 step 9: a strut with zero
    /// main size and this cross size, otherwise ignored.
    strut: Option<i32>,
}

impl Item {
    fn pb_h(&self) -> i32 {
        add(self.padding.horizontal(), self.border.horizontal())
    }
    fn pb_v(&self) -> i32 {
        add(self.padding.vertical(), self.border.vertical())
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Line {
    start: usize,
    end: usize,
    cross: i32,
    /// Largest distance from the margin-box top to the baseline, and below it, among the
    /// items aligned by their first (`asc`, `desc`) or last (`last_asc`, `last_desc`)
    /// baseline.
    asc: i32,
    desc: i32,
    last_asc: i32,
    last_desc: i32,
    /// Column: widest outer cross size among the items aligned by their first (`col_base`)
    /// or last (`col_last_base`) baseline, aligned together as one group.
    col_base: i32,
    col_last_base: i32,
    /// Physical offset of the line from the content-box cross start (top or left).
    pos: i32,
}

#[derive(Clone, Debug)]
struct Container {
    fi: usize,
    bx: u32,
    style: LayoutStyle,
    row: bool,
    main_rev: bool,
    wrap: bool,
    wrap_rev: bool,
    /// Content-box width (always definite) and definite content-box height.
    inner_w: i32,
    spec_h: Option<i32>,
    main_gap: i32,
    cross_gap: i32,
    items: Vec<Item>,
    abs: Vec<u32>,
    lines: Vec<Line>,
    inner_main: i32,
    inner_cross: i32,
    stage: Stage,
    next: usize,
    /// Item whose layout is running.
    cur: usize,
}

// ------------------------------------------------------------------ entry points

/// Lay out the contents of the flex container in frame `fi` (a box whose `display_inside`
/// is `Flex`), called when the frame starts. Returns `false` (block flow) for a replaced box.
pub(crate) fn layout(engine: &mut Engine<'_>, fi: usize) -> bool {
    let st = engine.st;
    let Some(f) = engine.frames.get(fi) else {
        return false;
    };
    let bx = f.bx;
    if !intrinsic::is_flex_container(st, bx) {
        return false;
    }
    ensure_deps(engine);
    let f = &engine.frames[fi];
    let s = *st.style(bx);
    let row = matches!(
        s.flex_direction,
        FlexDirection::Row | FlexDirection::RowReverse
    );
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
    let mut c = Container {
        fi,
        bx,
        style: s,
        row,
        main_rev: matches!(
            s.flex_direction,
            FlexDirection::RowReverse | FlexDirection::ColumnReverse
        ),
        wrap: s.flex_wrap != FlexWrap::Nowrap,
        wrap_rev: s.flex_wrap == FlexWrap::WrapReverse,
        inner_w,
        spec_h,
        main_gap: if row { col_gap } else { row_gap },
        cross_gap: if row { row_gap } else { col_gap },
        items: Vec::new(),
        abs: Vec::new(),
        lines: Vec::new(),
        inner_main: 0,
        inner_cross: 0,
        stage: Stage::Measure,
        next: 0,
        cur: 0,
    };
    collect(engine, &mut c);
    if c.row {
        row_main_sizes(engine, &mut c);
    } else {
        column_widths(&mut c);
    }
    engine.frames[fi].phase = Phase::Flex;
    engine.flex.stack.push(c);
    true
}

/// One step of the flex container in frame `fi` (phase [`Phase::Flex`]).
pub(crate) fn step(engine: &mut Engine<'_>, fi: usize) {
    let Some(mut c) = engine.flex.stack.pop() else {
        engine.frames[fi].phase = Phase::Finish;
        return;
    };
    if c.fi != fi {
        // Not ours (cannot happen): give up on this container, keep the other.
        engine.flex.stack.push(c);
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
                    engine.flex.stack.push(c);
                    return;
                }
                if c.row {
                    row_cross(engine, &mut c);
                } else {
                    column_main(engine, &mut c);
                }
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
                    engine.flex.stack.push(c);
                    return;
                }
                place(engine, &mut c);
                return;
            }
        }
    }
}

/// `bx` is the flex item being laid out right now: its frame's `w` is the used content width
/// flex layout gave it, which a table item must take as its own (CSS Flexbox 1 §9.7, the
/// "used main size"; the stretched or fit-content cross size in a column).
pub(crate) fn is_sized_item(engine: &Engine<'_>, bx: u32) -> bool {
    engine
        .flex
        .stack
        .last()
        .and_then(|c| c.items.get(c.cur))
        .is_some_and(|it| it.bx == bx)
}

/// The item frame on top of the container in frame `pi` is finished (`flow::pop_frame`).
pub(crate) fn item_done(engine: &mut Engine<'_>, pi: usize, f: &Frame) {
    let abs_len = engine.abs.len();
    let Some(c) = engine.flex.stack.last_mut() else {
        return;
    };
    if c.fi != pi {
        return;
    }
    let Some(it) = c.items.get_mut(c.cur) else {
        return;
    };
    it.frag = f.frag;
    // Sizes relative to the item's own padding and border: a table frame finishes with its
    // border box as content and no edges (WP-L3).
    let bb_w = add(f.w, add(f.padding.horizontal(), f.border.horizontal()));
    let bb_h = add(f.content_h, add(f.padding.vertical(), f.border.vertical()));
    it.content_h = sub(bb_h, it.pb_v()).max(0);
    it.laid_w = sub(bb_w, it.pb_h()).max(0);
    it.first_baseline = f.first_baseline;
    it.last_baseline = f.last_baseline;
    it.abs_to = abs_len;
}

// ------------------------------------------------------------------ collecting items

/// Compute [`FlexData::dep`] / [`FlexData::size`] for this pass if not done yet (grid layout
/// shares them and the second-layout budget).
pub(crate) fn ensure_deps(engine: &mut Engine<'_>) {
    let st = engine.st;
    if engine.flex.dep.len() != st.boxes.len() {
        let (dep, size) = dependencies(st);
        engine.flex.dep = dep;
        engine.flex.size = size;
    }
}

/// Per box: whether its layout reads its own definite height, and its subtree size. One
/// reverse pass (children have larger indices than their parents).
fn dependencies(st: &State) -> (Vec<bool>, Vec<u32>) {
    let n = st.boxes.len();
    let mut dep = vec![false; n];
    let mut size = vec![1u32; n];
    let pct = |l: Length| matches!(l, Length::Percent(_));
    for i in (0..n).rev() {
        let b = &st.boxes[i];
        let s = st.style_at(b.style);
        let mut d = pct(s.height)
            || pct(s.min_height)
            || pct(s.max_height)
            || matches!(s.flex_basis, FlexBasis::Length(Length::Percent(_)))
            || s.display_inside == DisplayInside::Table
            || (s.position == crate::style::Position::Relative
                && (pct(s.inset[0]) || pct(s.inset[2])))
            || (s.display_inside == DisplayInside::Flex && flex_reads_height(st, i as u32))
            || s.display_inside == DisplayInside::Grid
            || matches!(b.placement, Placement::Absolute | Placement::Fixed);
        let mut sz = 1u32;
        let mut visit = |c: u32| {
            if (c as usize) > i {
                if let (Some(&cd), Some(&cs)) = (dep.get(c as usize), size.get(c as usize)) {
                    d |= cd;
                    sz = sz.saturating_add(cs);
                }
            }
        };
        let mut c = b.first_child;
        let mut guard = 0usize;
        while c != NONE && guard <= n {
            visit(c);
            c = st.bx(c).map_or(NONE, |x| x.next_sibling);
            guard += 1;
        }
        if let Some(ifc) = st.ifcs.get(b.ifc as usize) {
            for it in &ifc.items {
                if let ItemKind::Atomic(x) | ItemKind::Float(x) | ItemKind::Abs(x) = it.kind {
                    visit(x);
                }
            }
        }
        dep[i] = d;
        size[i] = sz;
    }
    (dep, size)
}

/// Whether the layout of flex container `b` can change when it is given a definite height
/// at least as tall as its content (what stretching does). A column container lays out its
/// items the same unless free space is distributed (growing items, auto margins in the main
/// axis, `justify-content` other than start, reversal, wrapping); a row container unless an
/// item is aligned within the line other than at its start (stretched, centred, at the end)
/// or lines are wrapped. Percentages of the items are covered by the caller's walk.
fn flex_reads_height(st: &State, b: u32) -> bool {
    let s = st.style(b);
    if s.flex_wrap != FlexWrap::Nowrap {
        return true;
    }
    let column = matches!(
        s.flex_direction,
        FlexDirection::Column | FlexDirection::ColumnReverse
    );
    if column
        && (s.flex_direction == FlexDirection::ColumnReverse
            || !matches!(
                s.justify_content,
                JustifyContent::Normal
                    | JustifyContent::FlexStart
                    | JustifyContent::Start
                    | JustifyContent::Stretch
                    | JustifyContent::Left
            ))
    {
        return true;
    }
    let mut reads = false;
    intrinsic::for_each_item(st, b, |k| {
        let ks = st.style(k);
        reads |= if column {
            ks.flex_grow > 0
                || ks.margin[0].is_auto()
                || ks.margin[2].is_auto()
                // May shrink below its content when the height given is short.
                || (ks.flex_shrink > 0 && scroll_container(ks))
        } else {
            !matches!(
                ks.align_self.unwrap_or(s.align_items),
                AlignItems::FlexStart
                    | AlignItems::Start
                    | AlignItems::SelfStart
                    | AlignItems::Baseline
            ) || ks.margin[0].is_auto()
                || ks.margin[2].is_auto()
        };
    });
    reads
}

fn collect(engine: &mut Engine<'_>, c: &mut Container) {
    let st = engine.st;
    let Some(lb) = st.bx(c.bx) else { return };
    let mut k = lb.first_child;
    let mut guard = 0usize;
    while k != NONE && guard <= st.boxes.len() {
        guard += 1;
        let Some(kb) = st.bx(k) else { break };
        let next = kb.next_sibling;
        if matches!(kb.placement, Placement::Absolute | Placement::Fixed) {
            c.abs.push(k);
        } else if intrinsic::is_item(st, k) {
            let s = *st.style_at(kb.style);
            let e = edges(&s, c.inner_w);
            c.items.push(Item {
                bx: k,
                style: s,
                margin: e.margin,
                auto: [
                    s.margin[0].is_auto(),
                    s.margin[1].is_auto(),
                    s.margin[2].is_auto(),
                    s.margin[3].is_auto(),
                ],
                border: e.border,
                padding: e.padding,
                base: 0,
                hypo: 0,
                min_main: 0,
                max_main: MAX_COORD,
                main: 0,
                w: 0,
                spec_h: None,
                frag: NONE,
                content_h: 0,
                laid_w: 0,
                first_baseline: None,
                last_baseline: None,
                abs_from: 0,
                abs_to: 0,
                cross: 0,
                relayout: false,
                x: 0,
                y: 0,
                strut: None,
            });
        }
        k = next;
    }
    // `order`-modified document order (a stable sort).
    c.items.sort_by_key(|it| it.style.order);
}

/// Content-box min-/max-content widths of an item.
fn item_widths(engine: &mut Engine<'_>, bx: u32) -> (i32, i32) {
    let st = engine.st;
    if let Some(b) = st.bx(bx) {
        if b.kind == BoxKind::Replaced {
            // Natural size, attributes or ratio (the replaced-element rules of WP-L1); a
            // specified width is not a content size.
            let auto = st.style(bx).width.is_auto();
            // With the attributes mapped to CSS (presentational hints) the box has no
            // `attr_size`: its content size is the natural width, else what the replaced
            // rules give (the attribute's width, now the CSS width).
            let used = if auto {
                crate::replaced::used_width(st, bx, 0)
            } else {
                b.attr_size
                    .0
                    .or_else(|| {
                        crate::replaced::natural_and_ratio(st, bx)
                            .and_then(|(n, _)| n.map(|(w, _)| w))
                    })
                    .or_else(|| crate::replaced::used_width(st, bx, 0))
            };
            if let Some(a) = used {
                return (a, a);
            }
        }
    }
    intrinsic(st, engine.cache, bx)
}

/// What flex sizing needs of a replaced item whose content is known: its natural size in the
/// main axis and its preferred aspect ratio as `(main, cross)` terms.
#[derive(Clone, Copy, Debug)]
struct ReplacedItem {
    natural_main: Option<i32>,
    ratio: Option<(u32, u32)>,
}

fn replaced_item(st: &State, c: &Container, bx: u32) -> Option<ReplacedItem> {
    if st.bx(bx)?.kind != BoxKind::Replaced {
        return None;
    }
    let (natural, ratio) = crate::replaced::natural_and_ratio(st, bx)?;
    Some(ReplacedItem {
        natural_main: natural.map(|(w, h)| if c.row { w } else { h }),
        ratio: ratio.map(|(w, h)| if c.row { (w, h) } else { (h, w) }),
    })
}

/// `v * a / b` (a size converted through a ratio), saturating.
fn through(v: i32, (a, b): (u32, u32)) -> i32 {
    if b == 0 {
        return v;
    }
    crate::geom::clamp(i64::from(v) * i64::from(a) / i64::from(b))
}

/// Definite inner min / max cross sizes of an item.
fn cross_limits(c: &Container, it: &Item) -> (i32, Option<i32>) {
    let s = &it.style;
    let (min, max, base, pb) = if c.row {
        (s.min_height, s.max_height, c.spec_h, it.pb_v())
    } else {
        (s.min_width, s.max_width, Some(c.inner_w), it.pb_h())
    };
    let lo = min
        .resolve_opt(base)
        .map_or(0, |v| content_from_spec(s, v, pb));
    let hi = max.resolve_opt(base).map(|v| content_from_spec(s, v, pb));
    (lo, hi)
}

/// The main-axis content size of a replaced item (its min-content and max-content size are
/// the same): its inner cross size `cross` converted through the aspect ratio when there is
/// one and `cross` is known (§9.2 step 3 E), else its natural main size; with a ratio, kept
/// within the item's min / max cross sizes converted through it (§4.5).
fn replaced_main(c: &Container, it: &Item, r: &ReplacedItem, cross: Option<i32>) -> Option<i32> {
    let mut v = match (r.ratio, cross) {
        (Some(q), Some(x)) => through(x, q),
        _ => r.natural_main?,
    };
    if let Some(q) = r.ratio {
        let (lo, hi) = cross_limits(c, it);
        if let Some(hi) = hi {
            v = v.min(through(hi, q));
        }
        v = v.max(through(lo, q));
    }
    Some(v.max(0))
}

/// The `aspect-ratio` of a non-replaced item whose main-size property is automatic.
fn ratio_of(st: &State, c: &Container, it: &Item) -> Option<(u32, u32)> {
    if st.bx(it.bx)?.kind == BoxKind::Replaced {
        return None;
    }
    let s = &it.style;
    let auto = if c.row {
        s.width.is_auto() && s.size_keywords.width.is_none()
    } else {
        s.height.is_auto() && s.size_keywords.height.is_none()
    };
    auto.then(|| crate::measure::box_ratio(s)).flatten()
}

/// An inner cross size of a non-replaced item converted through its aspect ratio `r` into
/// the main axis.
fn to_main(c: &Container, it: &Item, r: (u32, u32), cross: i32) -> i32 {
    if c.row {
        crate::measure::ratio_convert(&it.style, r, cross, false, it.pb_v(), it.pb_h())
    } else {
        crate::measure::ratio_convert(&it.style, r, cross, true, it.pb_h(), it.pb_v())
    }
}

/// The inner cross size an item is known to have before its main size is resolved: its
/// definite cross-size property, or the stretched size in a single-line container with a
/// definite cross size (§9.8 1).
fn known_cross(c: &Container, it: &Item) -> Option<i32> {
    definite_cross(c, it).or_else(|| {
        let line = if c.row { c.spec_h } else { Some(c.inner_w) };
        let line = line.filter(|_| !c.wrap && stretches(c, it))?;
        let pb = if c.row { it.pb_v() } else { it.pb_h() };
        Some(clamp_cross(c, it, sub(sub(line, cross_margins(c, it)), pb)))
    })
}

/// The `align-self` of an item, with `auto` and `normal` resolved (§8.3).
fn align_of(c: &Container, it: &Item) -> AlignItems {
    match it.style.align_self.unwrap_or(c.style.align_items) {
        AlignItems::Normal => AlignItems::Stretch,
        a => a,
    }
}

/// The item's cross-size property, when definite (inner).
fn definite_cross(c: &Container, it: &Item) -> Option<i32> {
    let s = &it.style;
    if c.row {
        let pb = it.pb_v();
        s.height
            .resolve_opt(c.spec_h)
            .map(|v| clamp_height(s, content_from_spec(s, v, pb), c.spec_h, pb))
    } else {
        let pb = it.pb_h();
        s.width
            .resolve(c.inner_w)
            .map(|v| clamp_width(s, content_from_spec(s, v, pb), Some(c.inner_w), pb))
    }
}

/// `true` for items that `align-self: stretch` sizes in the cross axis: the cross-size
/// property computes to `auto` (a percentage that behaves as `auto` does not stretch) and
/// neither cross-axis margin is `auto`.
fn stretches(c: &Container, it: &Item) -> bool {
    let (margin_auto, size_auto) = if c.row {
        (it.auto[0] || it.auto[2], it.style.height.is_auto())
    } else {
        (it.auto[1] || it.auto[3], it.style.width.is_auto())
    };
    align_of(c, it) == AlignItems::Stretch && size_auto && !margin_auto
}

/// Margins in the cross axis (auto as 0).
fn cross_margins(c: &Container, it: &Item) -> i32 {
    if c.row {
        add(it.margin.top, it.margin.bottom)
    } else {
        add(it.margin.left, it.margin.right)
    }
}

/// Clamp an inner cross size by the item's min/max cross size.
fn clamp_cross(c: &Container, it: &Item, v: i32) -> i32 {
    if c.row {
        clamp_height(&it.style, v.max(0), c.spec_h, it.pb_v())
    } else {
        clamp_width(&it.style, v.max(0), Some(c.inner_w), it.pb_h())
    }
}

// ------------------------------------------------------------------ row containers

/// Row: flex base sizes, lines and flexible lengths, before any layout.
fn row_main_sizes(engine: &mut Engine<'_>, c: &mut Container) {
    c.inner_main = c.inner_w;
    for i in 0..c.items.len() {
        let bx = c.items[i].bx;
        let (mut lo, mut hi) = item_widths(engine, bx);
        if let Some(r) = replaced_item(engine.st, c, bx) {
            let it = &c.items[i];
            if let Some(v) = replaced_main(c, it, &r, known_cross(c, it)) {
                (lo, hi) = (v, v);
            }
        }
        // A non-replaced item with `aspect-ratio` and an automatic width: with a known
        // height its content size is the width through the ratio (§9.2 step 3 E). Its
        // max-height does not limit its width (csswg-drafts issue 10997).
        if let Some(r) = ratio_of(engine.st, c, &c.items[i]) {
            let it = &c.items[i];
            if let Some(x) = known_cross(c, it) {
                let t = to_main(c, it, r, x);
                (lo, hi) = (t, t);
            }
        }
        let it = &mut c.items[i];
        let s = it.style;
        let pb = it.pb_h();
        let w = c.inner_w;
        let spec = |l: Length| l.resolve(w).map(|v| content_from_spec(&s, v, pb));
        let avail = sub(sub(w, it.margin.horizontal()), pb).max(0);
        let content = |basis: FlexBasis| match basis {
            FlexBasis::MinContent => lo,
            FlexBasis::FitContent => hi.min(avail.max(lo)),
            _ => hi,
        };
        it.base = match s.flex_basis {
            FlexBasis::Length(l) => spec(l).unwrap_or(hi),
            FlexBasis::Auto => spec(s.width).unwrap_or(hi),
            b => content(b),
        }
        .max(0);
        it.max_main = spec(s.max_width).unwrap_or(MAX_COORD);
        it.min_main = if s.min_width.is_auto() {
            if scroll_container(&s) {
                0
            } else {
                let content = lo.min(it.max_main);
                match spec(s.width) {
                    Some(v) => v.min(content),
                    None => content,
                }
            }
        } else {
            spec(s.min_width).unwrap_or(0)
        };
        // A table is never narrower than its min-content width (CSS Tables 3 §3.9.3).
        if s.display_inside == DisplayInside::Table {
            it.min_main = it.min_main.max(lo);
        }
        it.hypo = it.base.min(it.max_main).max(it.min_main).max(0);
    }
    break_lines(c, Some(c.inner_w));
    flex_lines(c);
    let definite_line = !c.wrap && c.spec_h.is_some();
    for i in 0..c.items.len() {
        let it = &c.items[i];
        let w = it.main;
        let spec_h = definite_cross(c, it).or_else(|| {
            // A single line of a container with a definite height is that height: lay
            // stretched items out at their final height right away.
            (definite_line && stretches(c, it)).then(|| {
                let line = c.spec_h.unwrap_or(0);
                clamp_cross(c, it, sub(sub(line, cross_margins(c, it)), it.pb_v()))
            })
        });
        let it = &mut c.items[i];
        it.w = w;
        it.spec_h = spec_h;
    }
}

/// Row: line cross sizes, the container height, `align-content` and stretching, after every
/// item was laid out once.
fn row_cross(engine: &mut Engine<'_>, c: &mut Container) {
    for it in &mut c.items {
        it.cross = it.content_h;
    }
    row_lines(engine, c);
    if c.items
        .iter()
        .any(|it| it.style.visibility == Visibility::Collapse)
    {
        collapse_items(engine, c);
        row_lines(engine, c);
    }
    // Stretch.
    for i in 0..c.items.len() {
        let line = line_of(c, i);
        let it = &c.items[i];
        if !stretches(c, it) {
            continue;
        }
        let target = clamp_cross(c, it, sub(sub(line.cross, cross_margins(c, it)), it.pb_v()));
        let laid_spec = it.spec_h;
        // A stretched size is definite (§9.8): lay the item out again whenever it was laid out
        // without it and its content can see the difference.
        let needs = laid_spec != Some(target);
        let dep = reads_height(engine, it.bx, target < it.content_h);
        let budget = needs && dep && may_relayout(engine, it.bx);
        let it = &mut c.items[i];
        it.cross = target;
        if budget {
            it.relayout = true;
            it.spec_h = Some(target);
        }
    }
}

/// Row: line cross sizes, the container height and `align-content` (§9.4 steps 8, 9-15).
fn row_lines(engine: &Engine<'_>, c: &mut Container) {
    lines_cross(c);
    let s = c.style;
    let pb_v = {
        let f = &engine.frames[c.fi];
        add(f.padding.vertical(), f.border.vertical())
    };
    let cb_h = engine.frames[c.fi].cb_h;
    c.inner_cross = match c.spec_h {
        Some(h) => h,
        None => {
            let sum = lines_total(c);
            clamp_height(&s, sum, cb_h, pb_v)
        }
    };
    if !c.wrap {
        if let Some(l) = c.lines.first_mut() {
            l.cross = c.inner_cross;
        }
    }
    align_content(c);
}

/// Row, §9.4 step 9: every `visibility: collapse` item becomes a strut with the cross size of
/// its line (after `align-content`), and the lines are built and flexed again with the struts
/// at zero main size. Items whose width changes are laid out again at it; their heights are
/// those of the first layout until then.
fn collapse_items(engine: &mut Engine<'_>, c: &mut Container) {
    for i in 0..c.items.len() {
        if c.items[i].style.visibility == Visibility::Collapse {
            let cross = line_of(c, i).cross;
            let it = &mut c.items[i];
            it.strut = Some(cross);
            it.hypo = 0;
            it.main = 0;
        }
    }
    break_lines(c, Some(c.inner_w));
    flex_lines(c);
    for i in 0..c.items.len() {
        let it = &c.items[i];
        if it.strut.is_some() || it.main == it.laid_w {
            continue;
        }
        let budget = may_relayout(engine, it.bx);
        let it = &mut c.items[i];
        if budget {
            it.relayout = true;
            it.w = it.main;
        }
    }
}

// ------------------------------------------------------------------ column containers

/// Column: the width each item is laid out at.
fn column_widths(c: &mut Container) {
    for i in 0..c.items.len() {
        let it = &c.items[i];
        let w = match definite_cross(c, it) {
            Some(w) => w,
            None if stretches(c, it) && !c.wrap => {
                clamp_cross(c, it, sub(sub(c.inner_w, cross_margins(c, it)), it.pb_h()))
            }
            None => -1, // fit-content, below
        };
        let it = &mut c.items[i];
        it.w = w;
        it.spec_h = None;
    }
}

/// Fit-content widths need the intrinsic widths (the engine's cache), done when the item is
/// pushed.
fn fit_content_width(engine: &mut Engine<'_>, c: &Container, i: usize) -> i32 {
    let it = &c.items[i];
    let bx = it.bx;
    let avail = sub(sub(c.inner_w, cross_margins(c, it)), it.pb_h()).max(0);
    let (lo, hi) = item_widths(engine, bx);
    let it = &c.items[i];
    clamp_cross(c, it, hi.min(avail.max(lo)))
}

/// Column: base sizes from the measured heights, lines, flexible lengths, cross sizes.
fn column_main(engine: &mut Engine<'_>, c: &mut Container) {
    let f = &engine.frames[c.fi];
    let pb_v = add(f.padding.vertical(), f.border.vertical());
    let cb_h = f.cb_h;
    let s = c.style;
    // Content heights; a replaced item's comes from its width through its aspect ratio.
    let contents: Vec<i32> = c
        .items
        .iter()
        .map(|it| {
            replaced_item(engine.st, c, it.bx)
                .and_then(|r| replaced_main(c, it, &r, Some(it.laid_w)))
                .unwrap_or(it.content_h)
        })
        .collect();
    for (k, it) in c.items.iter_mut().enumerate() {
        let st = it.style;
        let pb = it.pb_v();
        let spec = |l: Length| {
            l.resolve_opt(c.spec_h)
                .map(|v| content_from_spec(&st, v, pb))
        };
        let content = contents.get(k).copied().unwrap_or(it.content_h);
        it.base = match st.flex_basis {
            FlexBasis::Length(l) => spec(l).unwrap_or(content),
            FlexBasis::Auto => spec(st.height).unwrap_or(content),
            _ => content,
        }
        .max(0);
        // An intrinsic size keyword is the content height in the block axis.
        it.max_main = match st.size_keywords.max_height {
            Some(_) => content,
            None => spec(st.max_height).unwrap_or(MAX_COORD),
        };
        it.min_main = if st.size_keywords.min_height.is_some() {
            content
        } else if st.min_height.is_auto() {
            if scroll_container(&st) {
                0
            } else {
                let content = content.min(it.max_main);
                match spec(st.height) {
                    Some(v) => v.min(content),
                    None => content,
                }
            }
        } else {
            spec(st.min_height).unwrap_or(0)
        };
        // A table is never shorter than its content (CSS Tables 3 §3.10.4), whatever its
        // `min-height`. The laid-out height includes the table's own `height`, so it is only
        // known to be the content's when it exceeds that `height`.
        if st.display_inside == DisplayInside::Table && spec(st.height).is_none_or(|h| h < content)
        {
            it.min_main = it.min_main.max(content);
        }
        it.hypo = it.base.min(it.max_main).max(it.min_main).max(0);
        it.cross = it.laid_w;
    }
    // Lines break at the definite height, else at a definite max-height.
    let limit = c.spec_h.or_else(|| {
        s.max_height
            .resolve_opt(cb_h)
            .map(|v| content_from_spec(&s, v, pb_v))
    });
    break_lines(c, limit);
    c.inner_main = match c.spec_h {
        Some(h) => h,
        None => {
            let longest = c
                .lines
                .iter()
                .map(|l| line_hypo_outer(c, l))
                .max()
                .unwrap_or(0);
            clamp_height(&s, longest, cb_h, pb_v)
        }
    };
    flex_lines(c);
    // Cross axis: the width is definite.
    lines_cross(c);
    c.inner_cross = c.inner_w;
    if !c.wrap {
        if let Some(l) = c.lines.first_mut() {
            l.cross = c.inner_cross;
        }
    }
    align_content(c);
    for i in 0..c.items.len() {
        let line = line_of(c, i);
        let stretch = stretches(c, &c.items[i]);
        let it = &c.items[i];
        // A replaced item with an automatic width takes it from its used height (§9.4 7).
        let ratio_w = replaced_item(engine.st, c, it.bx)
            .and_then(|r| r.ratio)
            .filter(|_| definite_cross(c, it).is_none());
        let w = if stretch {
            clamp_cross(c, it, sub(sub(line.cross, cross_margins(c, it)), it.pb_h()))
        } else if let Some((a, b)) = ratio_w {
            clamp_cross(c, it, through(it.main, (b, a)))
        } else {
            it.laid_w
        };
        let dep = reads_height(engine, it.bx, it.main < it.content_h);
        let definite = it.main != it.content_h || c.spec_h.is_some();
        let needs = w != it.laid_w || (definite && dep);
        let budget = needs && may_relayout(engine, it.bx);
        let it = &mut c.items[i];
        it.cross = w;
        if needs && budget {
            it.relayout = true;
            it.w = w;
            it.spec_h = Some(it.main);
        }
    }
}

// ------------------------------------------------------------------ lines

fn line_hypo_outer(c: &Container, l: &Line) -> i32 {
    let mut sum = 0i32;
    for (k, it) in c
        .items
        .get(l.start..l.end)
        .unwrap_or(&[])
        .iter()
        .enumerate()
    {
        if k > 0 {
            sum = add(sum, c.main_gap);
        }
        sum = add(sum, add(it.hypo, main_extra(c, it)));
    }
    sum
}

/// Margins, border and padding of an item in the main axis (none for a strut).
fn main_extra(c: &Container, it: &Item) -> i32 {
    if it.strut.is_some() {
        0
    } else if c.row {
        add(it.margin.horizontal(), it.pb_h())
    } else {
        add(it.margin.vertical(), it.pb_v())
    }
}

/// Collect items into lines (§9.3): break before an item that would overflow `limit`.
fn break_lines(c: &mut Container, limit: Option<i32>) {
    c.lines.clear();
    let n = c.items.len();
    if n == 0 {
        return;
    }
    if !c.wrap || limit.is_none() {
        c.lines.push(Line {
            start: 0,
            end: n,
            ..Line::default()
        });
        return;
    }
    let limit = limit.unwrap_or(MAX_COORD);
    let mut start = 0usize;
    let mut used = 0i32;
    for i in 0..n {
        let it = &c.items[i];
        let size = add(it.hypo, main_extra(c, it));
        if i > start && add(add(used, c.main_gap), size) > limit {
            c.lines.push(Line {
                start,
                end: i,
                ..Line::default()
            });
            start = i;
            used = size;
        } else if i > start {
            used = add(add(used, c.main_gap), size);
        } else {
            used = size;
        }
    }
    c.lines.push(Line {
        start,
        end: n,
        ..Line::default()
    });
}

/// Resolve the flexible lengths of every line (§9.7).
fn flex_lines(c: &mut Container) {
    for li in 0..c.lines.len() {
        let l = c.lines[li];
        let Some(items) = c.items.get(l.start..l.end) else {
            continue;
        };
        let real = items.iter().filter(|it| it.strut.is_none()).count();
        let gaps = mul(c.main_gap, real.saturating_sub(1));
        let flex: Vec<Flexible> = items
            .iter()
            .map(|it| match it.strut {
                Some(_) => Flexible {
                    base: 0,
                    hypo: 0,
                    min: 0,
                    max: 0,
                    extra: 0,
                    grow: 0,
                    shrink: 0,
                },
                None => Flexible {
                    base: it.base,
                    hypo: it.hypo,
                    min: it.min_main,
                    max: it.max_main,
                    extra: main_extra(c, it),
                    grow: it.style.flex_grow,
                    shrink: it.style.flex_shrink,
                },
            })
            .collect();
        let sizes = algo::resolve(&flex, sub(c.inner_main, gaps));
        for (it, v) in c.items[l.start..l.end].iter_mut().zip(sizes) {
            it.main = v.max(0);
        }
    }
}

fn mul(v: i32, n: usize) -> i32 {
    crate::geom::clamp(i64::from(v).saturating_mul(n as i64))
}

/// Does item `i` align by its baseline? Only row containers have baselines in the cross
/// axis; elsewhere `baseline` falls back to `flex-start` (§8.3).
fn baseline_kind(c: &Container, it: &Item) -> Option<bool> {
    let cross_auto = it.auto[0] || it.auto[2];
    if !c.row || cross_auto {
        return None;
    }
    match align_of(c, it) {
        AlignItems::Baseline => Some(false),
        AlignItems::LastBaseline => Some(true),
        _ => None,
    }
}

/// In a column, does item `it` align by its baseline (`Some(last)`)? Horizontal text has no
/// baseline in the column's cross axis, so the items are aligned as a group by their
/// synthesized baselines, the line-left (or line-right, for `last baseline`) margin edges:
/// the group sits at the cross-start (cross-end) of the line, and each item at the group's
/// left (right) edge (CSS Box Alignment 3 §9.3).
fn column_baseline(c: &Container, it: &Item) -> Option<bool> {
    if c.row || it.auto[1] || it.auto[3] {
        return None;
    }
    match align_of(c, it) {
        AlignItems::Baseline => Some(false),
        AlignItems::LastBaseline => Some(true),
        _ => None,
    }
}

/// Distance from the margin-box top of an item to its first (or last) baseline, synthesized
/// from the border-box bottom when it has none.
fn item_baseline(it: &Item, last: bool) -> i32 {
    let top = add(it.margin.top, add(it.border.top, it.padding.top));
    let b = if last {
        it.last_baseline
    } else {
        it.first_baseline
    };
    match b {
        Some(b) => add(top, b),
        None => add(it.margin.top, add(it.cross, it.pb_v())),
    }
}

fn outer_cross(c: &Container, it: &Item) -> i32 {
    if c.row {
        add(add(it.cross, it.pb_v()), cross_margins(c, it))
    } else {
        add(add(it.cross, it.pb_h()), cross_margins(c, it))
    }
}

/// Cross size of each line from its items' hypothetical cross sizes (§9.4 step 8).
fn lines_cross(c: &mut Container) {
    for li in 0..c.lines.len() {
        let mut l = c.lines[li];
        // The distances are signed: a baseline below the item's cross-end edge makes the
        // distance to that edge negative (§9.4 step 8).
        let up = |acc: &mut Option<i32>, v: i32| *acc = Some(acc.map_or(v, |a| a.max(v)));
        let mut max = 0;
        let (mut asc, mut desc, mut lasc, mut ldesc) = (None, None, None, None);
        l.col_base = 0;
        l.col_last_base = 0;
        for it in c.items.get(l.start..l.end).unwrap_or(&[]) {
            if let Some(strut) = it.strut {
                max = i32::max(max, strut);
                continue;
            }
            let outer = outer_cross(c, it);
            match column_baseline(c, it) {
                Some(false) => l.col_base = l.col_base.max(outer),
                Some(true) => l.col_last_base = l.col_last_base.max(outer),
                None => {}
            }
            match baseline_kind(c, it) {
                Some(last) => {
                    let b = item_baseline(it, last);
                    if last {
                        up(&mut lasc, b);
                        up(&mut ldesc, sub(outer, b));
                    } else {
                        up(&mut asc, b);
                        up(&mut desc, sub(outer, b));
                    }
                }
                None => max = i32::max(max, outer),
            }
        }
        let (asc, desc) = (asc.unwrap_or(0), desc.unwrap_or(0));
        let (lasc, ldesc) = (lasc.unwrap_or(0), ldesc.unwrap_or(0));
        l.cross = max.max(add(asc, desc)).max(add(lasc, ldesc)).max(0);
        l.asc = asc;
        l.desc = desc;
        l.last_asc = lasc;
        l.last_desc = ldesc;
        c.lines[li] = l;
    }
}

fn lines_total(c: &Container) -> i32 {
    let mut sum = 0i32;
    for (k, l) in c.lines.iter().enumerate() {
        if k > 0 {
            sum = add(sum, c.cross_gap);
        }
        sum = add(sum, l.cross);
    }
    sum
}

/// Position the lines in the cross axis (`align-content`, §9.4 step 15 and §8.4).
fn align_content(c: &mut Container) {
    let n = c.lines.len();
    if n == 0 {
        return;
    }
    let free = sub(c.inner_cross, lines_total(c));
    let mut how = match c.style.align_content {
        AlignContent::FlexStart | AlignContent::Baseline | AlignContent::LastBaseline => {
            Distribute::Start
        }
        AlignContent::FlexEnd => Distribute::End,
        AlignContent::Center => Distribute::Center,
        AlignContent::SpaceBetween => Distribute::SpaceBetween,
        AlignContent::SpaceAround => Distribute::SpaceAround,
        AlignContent::SpaceEvenly => Distribute::SpaceEvenly,
        AlignContent::Start => {
            if c.wrap_rev {
                Distribute::End
            } else {
                Distribute::Start
            }
        }
        AlignContent::End => {
            if c.wrap_rev {
                Distribute::Start
            } else {
                Distribute::End
            }
        }
        AlignContent::Normal | AlignContent::Stretch => {
            if free > 0 && c.wrap {
                let each = free / i32::try_from(n).unwrap_or(i32::MAX).max(1);
                let mut rest = sub(free, mul(each, n));
                for l in &mut c.lines {
                    l.cross = add(l.cross, each);
                    if rest > 0 {
                        let one = rest.min(1);
                        l.cross = add(l.cross, one);
                        rest -= one;
                    }
                }
            }
            Distribute::Start
        }
    };
    if !c.wrap {
        // A single-line container's line fills it (§9.4 step 15 does not apply).
        how = Distribute::Start;
    }
    let free = sub(c.inner_cross, lines_total(c));
    let (start, between) = algo::distribute(how, free, n);
    let mut pos = start;
    for li in 0..n {
        let cross = c.lines[li].cross;
        c.lines[li].pos = if c.wrap_rev {
            sub(sub(c.inner_cross, pos), cross)
        } else {
            pos
        };
        pos = add(add(add(pos, cross), c.cross_gap), between);
    }
}

fn line_of(c: &Container, i: usize) -> Line {
    c.lines
        .iter()
        .find(|l| l.start <= i && i < l.end)
        .copied()
        .unwrap_or_default()
}

// ------------------------------------------------------------------ item layouts

/// Offset of the margin box of an absolutely positioned child `s` from the content-box start
/// of the container: where it would sit as the sole flex item (§4.1), aligned by
/// `justify-content` and `align-self` (`stretch` and baselines as start; `safe` is not
/// distinguished by the style system). Auto margins count as zero. An axis whose size is not a fixed length is
/// left at the start (the size is only known once the box is laid out).
fn abs_static_offset(c: &Container, s: &LayoutStyle) -> (i32, i32) {
    let e = edges(s, c.inner_w);
    let outer = |spec: Length, pb: i32, m: i32| match spec {
        Length::Px(v) => Some(add(add(content_from_spec(s, v, pb), pb), m)),
        _ => None,
    };
    let w = outer(
        s.width,
        add(e.padding.horizontal(), e.border.horizontal()),
        e.margin.horizontal(),
    );
    let h = outer(
        s.height,
        add(e.padding.vertical(), e.border.vertical()),
        e.margin.vertical(),
    );
    let (main_size, cross_size) = if c.row { (w, h) } else { (h, w) };
    // Fraction of the free space before the box: 0 start, 1 centre, 2 end (halves).
    let main_at = match c.style.justify_content {
        JustifyContent::FlexEnd | JustifyContent::End => 2,
        JustifyContent::Right if c.row => 2,
        JustifyContent::Center | JustifyContent::SpaceAround | JustifyContent::SpaceEvenly => 1,
        _ => 0,
    };
    let main_at = if c.main_rev { 2 - main_at } else { main_at };
    let cross_at = match s.align_self.unwrap_or(c.style.align_items) {
        AlignItems::FlexEnd | AlignItems::End | AlignItems::SelfEnd => 2,
        AlignItems::Center => 1,
        _ => 0,
    };
    let cross_at = if c.wrap_rev { 2 - cross_at } else { cross_at };
    let place = |size: Option<i32>, inner: i32, at: i32| match size {
        Some(sz) => {
            // Unsafe alignment (the default for the static position): an overflowing box
            // aligned to the end sticks out at the start.
            let free = sub(inner, sz);
            ((i64::from(free) * i64::from(at)) / 2) as i32
        }
        None => 0,
    };
    let main = place(main_size, c.inner_main, main_at);
    let cross = place(cross_size, c.inner_cross, cross_at);
    if c.row { (main, cross) } else { (cross, main) }
}

/// Whether the layout of item `bx` can change when it is given a definite height; `shorter`
/// when that height is below the height its content took. [`flex_reads_height`] assumes
/// a height at least as tall as the content, so a flex container made shorter is always
/// laid out again (its items may shrink).
pub(crate) fn reads_height(engine: &Engine<'_>, bx: u32, shorter: bool) -> bool {
    engine.flex.dep.get(bx as usize).copied().unwrap_or(true)
        || (shorter && intrinsic::is_flex_container(engine.st, bx))
}

/// Allow one more second layout of `bx` (and its subtree) in this pass?
pub(crate) fn may_relayout(engine: &mut Engine<'_>, bx: u32) -> bool {
    let n = engine.st.boxes.len() as u64;
    let cost = u64::from(engine.flex.size.get(bx as usize).copied().unwrap_or(1));
    if engine.flex.extra.saturating_add(cost) > n.saturating_mul(2).saturating_add(1024) {
        return false;
    }
    engine.flex.extra += cost;
    true
}

/// Second-layout budget spent so far in this pass (WP-L4 hook: a subtree whose previous
/// layout is reused charges what that layout spent, see `incremental`).
pub(crate) fn budget_spent(engine: &Engine<'_>) -> u64 {
    engine.flex.extra
}

/// Charge `cost` to the second-layout budget (WP-L4 hook, see [`budget_spent`]).
pub(crate) fn charge_budget(engine: &mut Engine<'_>, cost: u64) {
    engine.flex.extra = engine.flex.extra.saturating_add(cost);
}

/// Positioned boxes queued by an item's previous layout belong to fragments that are
/// dropped: never lay them out.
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
    if c.items[i].w < 0 {
        let w = fit_content_width(engine, c, i);
        c.items[i].w = w;
    }
    let st = engine.st;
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
    let cb_h = c.spec_h;
    // A replaced item without a height of its own takes its natural (or ratio) height.
    // So does a non-replaced item with `aspect-ratio` (its height from its width).
    let spec_h = it.spec_h.or_else(|| {
        (b.kind == BoxKind::Replaced && it.style.height.is_auto())
            .then(|| crate::replaced::used_height(st, it.bx, it.w.max(0)))
            .flatten()
            .or_else(|| crate::flow::ratio_height(st, it.bx, it.w.max(0), it.pb_v()))
            .map(|h| clamp_height(&it.style, h, cb_h, it.pb_v()))
    });
    engine.frames[c.fi].waiting = Waiting::Flex;
    engine.frames.push(Frame {
        bx: it.bx,
        frag,
        bfc: 0,
        own_bfc: true,
        bfc_x: 0,
        bfc_y: 0,
        border_top_bfc: -add(it.border.top, it.padding.top),
        cb_w: c.inner_w,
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

// ------------------------------------------------------------------ placing

fn justify(c: &Container) -> Distribute {
    // `start`/`end`/`left`/`right` are physical; flex-start/flex-end follow the direction.
    let physical = |end: bool| {
        if end != c.main_rev {
            Distribute::End
        } else {
            Distribute::Start
        }
    };
    match c.style.justify_content {
        JustifyContent::Normal | JustifyContent::Stretch | JustifyContent::FlexStart => {
            Distribute::Start
        }
        JustifyContent::FlexEnd => Distribute::End,
        JustifyContent::Center => Distribute::Center,
        JustifyContent::SpaceBetween => Distribute::SpaceBetween,
        JustifyContent::SpaceAround => Distribute::SpaceAround,
        JustifyContent::SpaceEvenly => Distribute::SpaceEvenly,
        JustifyContent::Start => physical(false),
        JustifyContent::End => physical(true),
        // Left/right only mean something in the inline (row) axis (CSS Align 3 §6.1).
        JustifyContent::Left => physical(false),
        JustifyContent::Right => physical(c.row),
    }
}

/// Final sizes, positions and fragments; finishes the container's frame.
fn place(engine: &mut Engine<'_>, c: &mut Container) {
    let st = engine.st;
    // Items that were not laid out again take their final size by resizing the fragment.
    for it in &mut c.items {
        let (w, h) = if c.row {
            (it.main, it.cross)
        } else {
            (it.cross, it.main)
        };
        if let Some(fr) = engine.frags.get_mut(it.frag as usize) {
            let bw = add(w, it.pb_h());
            let bh = add(h, it.pb_v());
            if fr.w != bw && !c.row {
                // Only a width the content was not laid out for (budget exhausted).
                fr.w = bw;
            }
            fr.h = bh;
            // Content that overflows the new height still counts for the document height.
            fr.bottom = fr.bottom.max(bh);
        }
        // The content box a replaced item draws its image into (WP-L1) follows the resize.
        if let Some((r, _)) = engine.ext.replaced.get_mut(&it.frag) {
            r.width = w.max(0);
            r.height = h.max(0);
        }
        if c.row {
            it.cross = h;
        }
    }
    // Main axis.
    for li in 0..c.lines.len() {
        let l = c.lines[li];
        // Struts take no space and no gaps.
        let count = c
            .items
            .get(l.start..l.end)
            .unwrap_or(&[])
            .iter()
            .filter(|it| it.strut.is_none())
            .count();
        let mut used = mul(c.main_gap, count.saturating_sub(1));
        let mut autos = 0usize;
        for it in c.items.get(l.start..l.end).unwrap_or(&[]) {
            used = add(used, add(it.main, main_extra(c, it)));
            autos += if c.row {
                usize::from(it.auto[1]) + usize::from(it.auto[3])
            } else {
                usize::from(it.auto[0]) + usize::from(it.auto[2])
            };
        }
        let free = sub(c.inner_main, used);
        let (start, between) = if free > 0 && autos > 0 {
            let each = free / i32::try_from(autos).unwrap_or(i32::MAX).max(1);
            for it in c.items.get_mut(l.start..l.end).unwrap_or(&mut []) {
                if c.row {
                    if it.auto[3] {
                        it.margin.left = each;
                    }
                    if it.auto[1] {
                        it.margin.right = each;
                    }
                } else {
                    if it.auto[0] {
                        it.margin.top = each;
                    }
                    if it.auto[2] {
                        it.margin.bottom = each;
                    }
                }
            }
            (0, 0)
        } else {
            algo::distribute(justify(c), free, count)
        };
        let mut pos = start;
        for i in l.start..l.end {
            let outer = add(c.items[i].main, main_extra(c, &c.items[i]));
            let phys = if c.main_rev {
                sub(sub(c.inner_main, pos), outer)
            } else {
                pos
            };
            let it = &mut c.items[i];
            if c.row {
                it.x = phys;
            } else {
                it.y = phys;
            }
            if it.strut.is_none() {
                pos = add(add(add(pos, outer), c.main_gap), between);
            }
        }
    }
    // Cross axis.
    for li in 0..c.lines.len() {
        let l = c.lines[li];
        for i in l.start..l.end {
            let outer = outer_cross(c, &c.items[i]);
            let free = sub(l.cross, outer);
            let off = cross_offset(c, &l, i, free);
            let it = &mut c.items[i];
            if c.row {
                it.y = add(l.pos, off);
            } else {
                it.x = add(l.pos, off);
            }
        }
    }
    // Fragments, in `order`.
    let f = &engine.frames[c.fi];
    let (cx, cy) = (
        add(f.border.left, f.padding.left),
        add(f.border.top, f.padding.top),
    );
    let parent = f.frag;
    for it in &c.items {
        if let Some(fr) = engine.frags.get_mut(it.frag as usize) {
            fr.x = add(add(cx, it.x), it.margin.left);
            fr.y = add(add(cy, it.y), it.margin.top);
        }
        engine.attach(parent, it.frag);
    }
    // Absolutely positioned children: static position as if each were the sole flex item
    // (§4.1), for the axes in which its size is known before it is laid out.
    for &a in &c.abs {
        let cb = st.bx(a).map_or(0, |b| b.cb);
        let (dx, dy) = abs_static_offset(c, st.style(a));
        engine.abs.push(AbsEntry {
            bx: a,
            cb,
            static_frag: parent,
            sx: add(cx, dx),
            sy: add(cy, dy),
            done: false,
        });
        let idx = (engine.abs.len() - 1) as u32;
        engine.abs_by_cb.entry(cb).or_default().push(idx);
    }
    // Baselines (§8.5), relative to the content-box top.
    let first = container_baseline(c, false);
    let last = container_baseline(c, true);
    let inline_level = st.bx(c.bx).is_some_and(|b| b.kind == BoxKind::Atomic);
    let content = if c.row { c.inner_cross } else { c.inner_main };
    let fr = &mut engine.frames[c.fi];
    fr.cursor = content;
    fr.pending = Margin::default();
    fr.first_baseline = first;
    // An inline-level flex container exports its first baseline (`flow` reads the last).
    fr.last_baseline = if inline_level { first } else { last };
    fr.phase = Phase::Finish;
}

/// Offset of item `i`'s margin box from the physical start of line `l`.
fn cross_offset(c: &Container, l: &Line, i: usize, free: i32) -> i32 {
    let it = &c.items[i];
    let (a_start, a_end) = if c.row {
        (it.auto[0], it.auto[2])
    } else {
        (it.auto[3], it.auto[1])
    };
    if a_start || a_end {
        // Auto margins take the free space (§8.1); when there is none the item sits at the
        // physical start of the line.
        if free <= 0 {
            return 0;
        }
        return match (a_start, a_end) {
            (true, true) => free / 2,
            (true, false) => free,
            _ => 0,
        };
    }
    if let Some(last) = baseline_kind(c, it) {
        // The baseline-sharing group sits at the cross-start of the line for `baseline`, at
        // its cross-end for `last baseline`; `wrap-reverse` puts cross-start at the bottom.
        let b = item_baseline(it, last);
        let at_bottom = last != c.wrap_rev;
        let (asc, group) = if last {
            (l.last_asc, add(l.last_asc, l.last_desc))
        } else {
            (l.asc, add(l.asc, l.desc))
        };
        let top = if at_bottom { sub(l.cross, group) } else { 0 };
        return add(top, sub(asc, b));
    }
    if let Some(last) = column_baseline(c, it) {
        let outer = sub(l.cross, free);
        let group = if last { l.col_last_base } else { l.col_base };
        let at_end = last != c.wrap_rev;
        let start = if at_end { sub(l.cross, group) } else { 0 };
        return if last {
            add(start, sub(group, outer))
        } else {
            start
        };
    }
    let align = align_of(c, it);
    let logical = match align {
        AlignItems::FlexEnd => free,
        AlignItems::Center => free / 2,
        AlignItems::Start | AlignItems::SelfStart => {
            if c.wrap_rev {
                free
            } else {
                0
            }
        }
        AlignItems::End | AlignItems::SelfEnd => {
            if c.wrap_rev {
                0
            } else {
                free
            }
        }
        _ => 0,
    };
    // `wrap-reverse` swaps cross-start and cross-end; `start`/`end` above are physical.
    match align {
        AlignItems::Start | AlignItems::SelfStart | AlignItems::End | AlignItems::SelfEnd => {
            if c.wrap_rev {
                sub(free, logical)
            } else {
                logical
            }
        }
        _ if c.wrap_rev => sub(free, logical),
        _ => logical,
    }
}

/// The first (or last) baseline of the container (§8.5), from its visually first (last)
/// line — the top one in a row, the line-left one in a column, so the logically last line
/// with `wrap-reverse`: the shared baseline of its baseline-aligned items, else the baseline
/// of its startmost (endmost) item.
fn container_baseline(c: &Container, last: bool) -> Option<i32> {
    let l = if last != c.wrap_rev {
        c.lines.last()
    } else {
        c.lines.first()
    }?;
    let items = c.items.get(l.start..l.end)?;
    if c.row {
        if let Some(it) = items.iter().find(|it| baseline_kind(c, it) == Some(false)) {
            return Some(add(it.y, item_baseline(it, false)));
        }
    }
    // The startmost item of a reversed line is its last one in order.
    let pick = if last != c.main_rev {
        items.last()
    } else {
        items.first()
    }?;
    Some(add(pick.y, item_baseline(pick, last)))
}

/// A scroll container has no automatic minimum size (§4.5); `overflow: clip` is not one.
fn scroll_container(s: &LayoutStyle) -> bool {
    let scrolls = |o: OverflowAxis| {
        matches!(
            o,
            OverflowAxis::Hidden | OverflowAxis::Scroll | OverflowAxis::Auto
        )
    };
    scrolls(s.overflow_x) || scrolls(s.overflow_y)
}
