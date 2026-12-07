//! Intrinsic (min-content / max-content) widths of flex containers (CSS Flexbox 1 §9.9).
//!
//! A row container's widths follow §9.9.1: each item contributes its min-/max-content
//! contribution (§9.9.3: bounded by its flex base size when it cannot grow or shrink), and the
//! container takes the smallest width at which flex layout gives every item its contribution
//! as far as its flex factors allow ("desired flex fractions"), plus the gaps. A multi-line
//! container's min-content width is its largest min-content contribution. A column
//! container's width is its cross size: the largest contribution of each kind; a wrapping
//! column with a fixed `height` / `max-height` breaks its fixed-height items into columns and
//! adds up their widths. `visibility: collapse` items contribute nothing to a row.

use crate::boxtree::{BoxKind, ItemKind, NONE, Placement, State};
use crate::geom::{MAX_COORD, add};
use crate::measure::{clamp_width, content_from_spec, edges, intrinsic, outer};
use crate::style::{
    AlignItems, Display, DisplayInside, FlexBasis, FlexDirection, FlexWrap, LayoutStyle, Length,
};

/// The flex items of container `b`, in document order (absolutely positioned children and
/// anonymous items holding only white space are not flex items).
pub(crate) fn for_each_item(st: &State, b: u32, mut f: impl FnMut(u32)) {
    let Some(lb) = st.bx(b) else { return };
    let mut c = lb.first_child;
    let mut n = 0usize;
    while c != NONE && n <= st.boxes.len() {
        let Some(cb) = st.bx(c) else { break };
        if is_item(st, c) {
            f(c);
        }
        c = cb.next_sibling;
        n += 1;
    }
}

/// `true` when child box `c` of a flex container is a flex item.
pub(crate) fn is_item(st: &State, c: u32) -> bool {
    let Some(cb) = st.bx(c) else { return false };
    if matches!(cb.placement, Placement::Absolute | Placement::Fixed) {
        return false;
    }
    if cb.kind == BoxKind::Anon && cb.first_child == NONE {
        // A run of text that is only white space is not rendered, whatever `white-space`
        // says (CSS Flexbox 1 §4).
        let Some(ifc) = st.ifcs.get(cb.ifc as usize) else {
            return false;
        };
        let only_space = ifc.items.iter().all(|it| match it.kind {
            ItemKind::Text { .. } | ItemKind::Break => ifc
                .text
                .get(it.start as usize..it.end as usize)
                .is_some_and(|t| {
                    t.chars()
                        .all(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}'))
                }),
            _ => false,
        });
        return ifc.has_lines && !only_space;
    }
    true
}

/// Margin-box `(min, max)` contribution of item `c`, as `measure::outer` but keeping negative
/// margins (an item may take less than no space, §9.9).
fn contribution(st: &State, cache: &mut [Option<(i32, i32)>], c: u32) -> (i32, i32) {
    let s = *st.style(c);
    let px = |l: Length| match l {
        Length::Px(v) => v,
        _ => 0,
    };
    let margins = add(px(s.margin[1]), px(s.margin[3]));
    if margins >= 0 {
        return outer(st, cache, c);
    }
    let e = edges(&s, 0);
    let pb = add(e.padding.horizontal(), e.border.horizontal());
    let attr_w = match st.bx(c) {
        Some(b) if b.kind == BoxKind::Replaced => crate::replaced::used_width(st, c, 0),
        _ => None,
    };
    let (mut lo, mut hi) = match (s.width, attr_w) {
        (Length::Px(v), _) => {
            let v = content_from_spec(&s, v, pb);
            (v, v)
        }
        (Length::Auto, Some(a)) => (a, a),
        _ => intrinsic(st, cache, c),
    };
    if matches!(s.max_width, Length::Px(_)) || matches!(s.min_width, Length::Px(_)) {
        lo = clamp_width(&s, lo, Some(0), pb);
        hi = clamp_width(&s, hi, Some(0), pb);
    }
    let extra = add(pb, margins);
    (add(lo, extra), add(hi, extra))
}

/// `true` when box `b` lays out its contents as a flex container.
pub(crate) fn is_flex_container(st: &State, b: u32) -> bool {
    let Some(lb) = st.bx(b) else { return false };
    let s = st.style_at(lb.style);
    lb.kind != BoxKind::Replaced
        && lb.ifc == NONE
        && s.display != Display::None
        && s.display_inside == DisplayInside::Flex
}

/// Content-box `(min-content, max-content)` widths of flex container `b`, or `None` when `b`
/// is not a flex container. The items' own values must be in `cache` already (the caller,
/// `measure::intrinsic`, computes children first).
pub(crate) fn intrinsic_content(
    st: &State,
    cache: &mut [Option<(i32, i32)>],
    b: u32,
) -> Option<(i32, i32)> {
    if !is_flex_container(st, b) {
        return None;
    }
    let s = *st.style(b);
    let row = matches!(
        s.flex_direction,
        FlexDirection::Row | FlexDirection::RowReverse
    );
    let wrap = s.flex_wrap != FlexWrap::Nowrap;
    // Percentage gaps resolve against an unknown size here: 0.
    let gap = match s.column_gap {
        Length::Px(v) => v.max(0),
        _ => 0,
    };
    let mut items = Vec::new();
    for_each_item(st, b, |c| items.push(c));
    if !row {
        // The container's width is its cross size: the largest contribution of each kind.
        let (mut min, mut max) = (0i32, 0i32);
        for &c in &items {
            let (lo, hi) = contribution(st, cache, c);
            min = min.max(lo);
            max = max.max(hi);
        }
        if wrap {
            if let Some(v) = column_wrap_width(st, cache, &s, &items, gap) {
                max = max.max(v);
            }
        }
        return Some((min.max(0), max.max(min).max(0)));
    }
    let line = match s.height {
        Length::Px(v) if !wrap => {
            let ce = edges(&s, 0);
            Some(content_from_spec(
                &s,
                v,
                add(ce.padding.vertical(), ce.border.vertical()),
            ))
        }
        _ => None,
    };
    // A `visibility: collapse` item is a strut of zero main size (§4.4).
    let flex: Vec<RowItem> = items
        .iter()
        .filter(|&&c| st.style(c).visibility != crate::style::Visibility::Collapse)
        .map(|&c| row_item(st, cache, c, &s, line))
        .collect();
    let gaps = crate::geom::clamp(i64::from(gap) * flex.len().saturating_sub(1) as i64);
    let max = add(row_size(&flex, |it| (it.base, it.max_contrib)), gaps);
    let min = if wrap {
        // A multi-line container: the largest min-content contribution (§9.9.1).
        flex.iter()
            .map(|it| add(it.min_contrib, it.extra))
            .max()
            .unwrap_or(0)
    } else {
        add(row_size(&flex, |it| (it.min_base, it.min_contrib)), gaps)
    };
    Some((min.max(0), max.max(min).max(0)))
}

/// Max-content width of a multi-line column container whose lines break at a fixed length
/// (`height` or `max-height` in px): its items are collected into lines as layout does, and
/// the width is the sum of the lines' largest max-content contributions plus the column
/// gaps. `None` when that length or an item's main size is not a fixed length (the main
/// sizes would need a layout of the items), or the items fit one line.
fn column_wrap_width(
    st: &State,
    cache: &mut [Option<(i32, i32)>],
    s: &crate::style::LayoutStyle,
    items: &[u32],
    col_gap: i32,
) -> Option<i32> {
    let ce = edges(s, 0);
    let cpb = add(ce.padding.vertical(), ce.border.vertical());
    let limit = match (s.height, s.max_height) {
        (Length::Px(v), _) | (Length::Auto, Length::Px(v)) => content_from_spec(s, v, cpb),
        _ => return None,
    };
    let row_gap = match s.row_gap {
        Length::Px(v) => v.max(0),
        _ => 0,
    };
    let mut sized = Vec::with_capacity(items.len());
    for &c in items {
        let cs = st.style(c);
        let e = edges(cs, 0);
        let pb = add(e.padding.vertical(), e.border.vertical());
        let px = |l: Length| match l {
            Length::Px(v) => Some(content_from_spec(cs, v, pb)),
            _ => None,
        };
        let base = match cs.flex_basis {
            FlexBasis::Length(l) => px(l)?,
            FlexBasis::Auto => px(cs.height)?,
            _ => return None,
        };
        let lo = px(cs.min_height).unwrap_or(0);
        let hi = px(cs.max_height).unwrap_or(MAX_COORD);
        let size = base.min(hi).max(lo);
        let margins = match (cs.margin[0], cs.margin[2]) {
            (Length::Px(a), Length::Px(b)) => add(a, b),
            (Length::Px(a), _) | (_, Length::Px(a)) => a,
            _ => 0,
        };
        sized.push((cs.order, add(add(size, pb), margins), c));
    }
    sized.sort_by_key(|&(order, _, _)| order);
    let mut lines: Vec<i32> = Vec::new();
    let (mut used, mut cross, mut count) = (0i32, 0i32, 0usize);
    for &(_, size, c) in &sized {
        let w = contribution(st, cache, c).1;
        if count > 0 && add(add(used, row_gap), size) > limit {
            lines.push(cross);
            (used, cross, count) = (size, w, 1);
        } else {
            used = if count > 0 {
                add(add(used, row_gap), size)
            } else {
                size
            };
            cross = cross.max(w);
            count += 1;
        }
    }
    lines.push(cross);
    if lines.len() < 2 {
        return None;
    }
    let gaps = crate::geom::clamp(i64::from(col_gap) * (lines.len() - 1) as i64);
    Some(add(lines.into_iter().fold(0, add), gaps))
}

/// What §9.9.1 needs of one item of a row container. Sizes are inner (content box) except
/// `extra`, the margins, borders and padding.
#[derive(Clone, Copy, Debug)]
struct RowItem {
    /// Flex base size, and the one under a min-content constraint (a content-based basis
    /// is then the min-content size).
    base: i32,
    min_base: i32,
    min: i32,
    max: i32,
    extra: i32,
    grow: i32,
    shrink: i32,
    /// Min-content / max-content contributions (§9.9.3), inner.
    min_contrib: i32,
    max_contrib: i32,
}

/// `line` is the inner height of the container's single line when it is a fixed length: an
/// item with `aspect-ratio` stretched to it takes its width from it.
fn row_item(
    st: &State,
    cache: &mut [Option<(i32, i32)>],
    c: u32,
    container: &LayoutStyle,
    line: Option<i32>,
) -> RowItem {
    let s = *st.style(c);
    let e = edges(&s, 0);
    let pb = add(e.padding.horizontal(), e.border.horizontal());
    let px = |l: Length| match l {
        Length::Px(v) => v,
        _ => 0,
    };
    let extra = add(pb, add(px(s.margin[1]), px(s.margin[3])));
    let replaced = match st.bx(c) {
        Some(b) if b.kind == BoxKind::Replaced && s.width.is_auto() => {
            crate::replaced::used_width(st, c, 0)
        }
        _ => None,
    };
    let (mut lo, mut hi) = match replaced {
        Some(w) => (w, w),
        None => intrinsic(st, cache, c),
    };
    let stretched = matches!(
        s.align_self.unwrap_or(container.align_items),
        AlignItems::Normal | AlignItems::Stretch
    ) && s.height.is_auto()
        && !s.margin[0].is_auto()
        && !s.margin[2].is_auto();
    let is_box = st.bx(c).is_some_and(|b| b.kind != BoxKind::Replaced);
    let pb_v = add(e.padding.vertical(), e.border.vertical());
    let stretched_inner = line.map(|h| (h - px(s.margin[0]) - px(s.margin[2]) - pb_v).max(0));
    // With a fixed height, a non-replaced item with `aspect-ratio` contributes the width
    // through the ratio, at least its min-content width (CSS Sizing 4 §5.1).
    if let (true, Length::Auto, Some(r), Length::Px(h)) =
        (is_box, s.width, crate::measure::box_ratio(&s), s.height)
    {
        let inner = content_from_spec(&s, h, pb_v);
        let t = crate::measure::ratio_convert(&s, r, inner, false, pb_v, pb).max(lo);
        (lo, hi) = (t, t);
    }
    if let (true, true, Length::Auto, Some(r), Some(inner)) = (
        stretched,
        is_box,
        s.width,
        crate::measure::box_ratio(&s),
        stretched_inner,
    ) {
        let t = crate::measure::ratio_convert(&s, r, inner, false, pb_v, pb);
        (lo, hi) = (lo.max(t), hi.max(t));
    }
    // A replaced item stretched to the line takes its width from that height through its
    // aspect ratio (§9.2 step 3 E, as in layout).
    if let (true, false, Length::Auto, Some(inner)) = (stretched, is_box, s.width, stretched_inner)
    {
        if let Some((_, Some((rw, rh)))) = crate::replaced::natural_and_ratio(st, c) {
            let t = crate::geom::clamp(i64::from(inner) * i64::from(rw) / i64::from(rh.max(1)));
            (lo, hi) = (t, t);
        }
    }
    let spec = |l: Length| match l {
        Length::Px(v) => Some(content_from_spec(&s, v, pb)),
        _ => None,
    };
    let pref = spec(s.width);
    // A percentage basis or width resolves against the indefinite size being computed: as
    // `content` / `auto`.
    let basis = |content: i32| {
        match s.flex_basis {
            FlexBasis::Length(l) => spec(l).unwrap_or(content),
            FlexBasis::Auto => pref.unwrap_or(content),
            FlexBasis::MinContent => lo,
            _ => content,
        }
        .max(0)
    };
    let (base, min_base) = (basis(hi), basis(lo));
    let max = spec(s.max_width).unwrap_or(MAX_COORD);
    let min = if s.min_width.is_auto() {
        if super::scroll_container(&s) {
            0
        } else {
            let content = lo.min(max);
            pref.map_or(content, |p| p.min(content))
        }
    } else {
        spec(s.min_width).unwrap_or(0)
    };
    let (grow, shrink) = (s.flex_grow.max(0), s.flex_shrink.max(0));
    // §9.9.3: the larger of the intrinsic size and the preferred size, at most the flex base
    // size if the item cannot grow, at least it if it cannot shrink, within min / max.
    let contrib = |size: i32, base: i32| {
        let mut v = size.max(pref.unwrap_or(0));
        if grow == 0 {
            v = v.min(base);
        }
        if shrink == 0 {
            v = v.max(base);
        }
        v.min(max).max(min).max(0)
    };
    RowItem {
        base,
        min_base,
        min,
        max,
        extra,
        grow,
        shrink,
        min_contrib: contrib(lo, min_base),
        max_contrib: contrib(hi, base),
    }
}

/// Fixed-point scale of the desired flex fraction of a shrinking item (a pure number).
const SHRINK_SCALE: i128 = 1 << 20;

/// The width of a single-line row container that gives each item its contribution `want`
/// as far as its flexibility allows (§9.9.1): the greatest "desired flex fraction" of the
/// items, then each item's flex base size plus its share of that fraction, clamped by its
/// min / max size. Returns the sum of the outer sizes (gaps excluded).
fn row_size(items: &[RowItem], want: impl Fn(&RowItem) -> (i32, i32)) -> i32 {
    let scale = i128::from(crate::style::FLEX_FACTOR_SCALE);
    // Growing fractions are 1/64 px per unit of flex-grow (a factor below 1 counts as 1);
    // shrinking ones are `SHRINK_SCALE` per unit of scaled flex-shrink (flex-shrink times the
    // flex base size).
    let mut grow_frac: Option<i128> = None;
    let mut shrink_frac: Option<i128> = None;
    let mut zero = false;
    for it in items {
        let (base, want) = want(it);
        let diff = i128::from(want) - i128::from(base);
        if diff > 0 {
            let f = diff * scale / i128::from(it.grow).max(scale);
            grow_frac = Some(grow_frac.map_or(f, |g| g.max(f)));
        } else if diff < 0 {
            let scaled = i128::from(it.shrink) * i128::from(base);
            // An item that cannot shrink asks for negative infinity: it never wins.
            if scaled > 0 {
                let f = diff * scale * SHRINK_SCALE / scaled;
                shrink_frac = Some(shrink_frac.map_or(f, |g| g.max(f)));
            }
        } else {
            zero = true;
        }
    }
    let sum_grow: i128 = items.iter().map(|it| i128::from(it.grow)).sum();
    let sum_shrink: i128 = items.iter().map(|it| i128::from(it.shrink)).sum();
    let mut total: i64 = 0;
    for it in items {
        let base = i128::from(want(it).0);
        let size = match (grow_frac, zero, shrink_frac) {
            (Some(mut f), _, _) => {
                if sum_grow > 0 && sum_grow < scale {
                    f = f * scale / sum_grow;
                }
                base + i128::from(it.grow) * f / scale
            }
            (None, false, Some(mut f)) => {
                if sum_shrink < scale {
                    f = f * sum_shrink / scale;
                }
                base + i128::from(it.shrink) * base * f / (scale * SHRINK_SCALE)
            }
            _ => base,
        };
        let size = size.clamp(0, i128::from(MAX_COORD)) as i32;
        let size = size.min(it.max).max(it.min);
        total = total.saturating_add(i64::from(add(size, it.extra)));
    }
    crate::geom::clamp(total)
}
