//! Intrinsic (min-content / max-content) widths of flex containers (CSS Flexbox 1 §9.9).
//!
//! As in the major engines, the contributions of the items are their own min-/max-content
//! contributions (`flex-basis` is not consulted): a row container's max-content width is the
//! sum of its items' max-content contributions plus the gaps, its min-content width the sum of
//! the min-content contributions (single-line) or the largest one (multi-line); a column
//! container takes the largest contribution of each kind.

use crate::boxtree::{BoxKind, ItemKind, NONE, Placement, State};
use crate::geom::add;
use crate::measure::{clamp_width, content_from_spec, edges, intrinsic, outer};
use crate::style::{Display, DisplayInside, FlexDirection, FlexWrap, Length};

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
    let (mut min, mut max) = (0i32, 0i32);
    let mut items = Vec::new();
    for_each_item(st, b, |c| items.push(c));
    for (n, c) in items.into_iter().enumerate() {
        let (lo, hi) = contribution(st, cache, c);
        if row {
            if n > 0 {
                max = add(max, gap);
                if !wrap {
                    min = add(min, gap);
                }
            }
            max = add(max, hi);
            min = if wrap { min.max(lo) } else { add(min, lo) };
        } else {
            min = min.max(lo);
            max = max.max(hi);
        }
    }
    Some((min.max(0), max.max(min).max(0)))
}
