//! Width measurement: text widths from cached glyph prefix sums, box edges, and intrinsic
//! (min-content / max-content) widths for shrink-to-fit (CSS 2.1 §10.3.5).
//!
//! Intrinsic widths do not depend on the available width (percentages count as 0 / `auto`), so
//! they are computed once per box, bottom-up with an explicit stack, and cached across
//! relayouts.

use crate::boxtree::{BoxKind, Ifc, ItemKind, NONE, State};
use crate::geom::{Edges, add, clamp, sub};
use crate::style::{BoxSizing, LayoutStyle, Length, OverflowWrap};

/// Width of paragraph bytes `[a, b)` of a text item whose spans are `spans`.
pub(crate) fn text_width(ifc: &Ifc, spans: (u32, u32), a: u32, b: u32) -> i32 {
    let mut w: i64 = 0;
    for s in ifc
        .spans
        .get(spans.0 as usize..spans.1 as usize)
        .unwrap_or(&[])
    {
        let (lo, hi) = (a.max(s.start), b.min(s.end));
        if lo >= hi {
            continue;
        }
        let (ga, gb) = glyph_range(ifc, s, lo, hi);
        let p = |g: u32| -> i64 {
            ifc.prefix
                .get((s.p0 + (g - s.g0)) as usize)
                .copied()
                .map_or(0, i64::from)
        };
        w += p(gb) - p(ga);
    }
    clamp(w)
}

/// Glyphs of span `s` whose cluster lies in `[a, b)`.
pub(crate) fn glyph_range(ifc: &Ifc, s: &crate::boxtree::Span, a: u32, b: u32) -> (u32, u32) {
    let cl = ifc
        .clusters
        .get(s.g0 as usize..s.g1 as usize)
        .unwrap_or(&[]);
    let ga = s.g0 + cl.partition_point(|&c| c < a) as u32;
    let gb = s.g0 + cl.partition_point(|&c| c < b) as u32;
    (ga, gb.max(ga))
}

/// Margins (auto = 0), borders and paddings of a box, resolved against `cb_w`.
pub(crate) struct BoxEdges {
    pub margin: Edges,
    pub border: Edges,
    pub padding: Edges,
    pub auto_left: bool,
    pub auto_right: bool,
}

pub(crate) fn edges(s: &LayoutStyle, cb_w: i32) -> BoxEdges {
    let m = |i: usize| s.margin[i].resolve_or_zero(cb_w);
    let p = |i: usize| s.padding[i].resolve_or_zero(cb_w).max(0);
    let b = s.used_border();
    BoxEdges {
        margin: Edges {
            top: m(0),
            right: m(1),
            bottom: m(2),
            left: m(3),
        },
        border: Edges {
            top: b[0],
            right: b[1],
            bottom: b[2],
            left: b[3],
        },
        padding: Edges {
            top: p(0),
            right: p(1),
            bottom: p(2),
            left: p(3),
        },
        auto_left: s.margin[3].is_auto(),
        auto_right: s.margin[1].is_auto(),
    }
}

/// Content width from a specified `width` value, honoring `box-sizing`.
pub(crate) fn content_from_spec(s: &LayoutStyle, spec: i32, pb_h: i32) -> i32 {
    match s.box_sizing {
        BoxSizing::ContentBox => spec.max(0),
        BoxSizing::BorderBox => sub(spec, pb_h).max(0),
    }
}

/// Apply `min-width` / `max-width` (resolved against `cb_w`) to a content width.
pub(crate) fn clamp_width(s: &LayoutStyle, w: i32, cb_w: Option<i32>, pb_h: i32) -> i32 {
    let mut w = w;
    if let Some(max) = s.max_width.resolve_opt(cb_w) {
        w = w.min(content_from_spec(s, max, pb_h));
    }
    let min = s.min_width.resolve_opt(cb_w).unwrap_or(0);
    w.max(content_from_spec(s, min, pb_h)).max(0)
}

/// The preferred aspect ratio `(width, height)` of a non-replaced box (`aspect-ratio` with a
/// ratio; `auto` only matters for replaced boxes), or `None`.
pub(crate) fn box_ratio(s: &LayoutStyle) -> Option<(u32, u32)> {
    s.aspect_ratio.ratio.filter(|&(a, b)| a > 0 && b > 0)
}

/// Converts a size through `aspect-ratio` (CSS Sizing 4 §5): the content size in the other
/// axis of a box whose content size in one axis is `v`. `to_height` converts a width; `pb_from`
/// / `pb_to` are the padding plus border in the two axes (the ratio applies to the border box
/// under `box-sizing: border-box`).
pub(crate) fn ratio_convert(
    s: &LayoutStyle,
    (rw, rh): (u32, u32),
    v: i32,
    to_height: bool,
    pb_from: i32,
    pb_to: i32,
) -> i32 {
    let (num, den) = if to_height { (rh, rw) } else { (rw, rh) };
    let scale = |x: i32| clamp(i64::from(x) * i64::from(num) / i64::from(den.max(1)));
    match s.box_sizing {
        BoxSizing::ContentBox => scale(v).max(0),
        BoxSizing::BorderBox => sub(scale(add(v, pb_from)), pb_to).max(0),
    }
}

/// Apply `min-height` / `max-height` to a content height.
pub(crate) fn clamp_height(s: &LayoutStyle, h: i32, cb_h: Option<i32>, pb_v: i32) -> i32 {
    let mut h = h;
    if let Some(max) = s.max_height.resolve_opt(cb_h) {
        h = h.min(content_from_spec(s, max, pb_v));
    }
    let min = s.min_height.resolve_opt(cb_h).unwrap_or(0);
    h.max(content_from_spec(s, min, pb_v)).max(0)
}

/// Content-box `(min-content, max-content)` widths of box `bx` (cached).
pub(crate) fn intrinsic(st: &State, cache: &mut [Option<(i32, i32)>], bx: u32) -> (i32, i32) {
    if let Some(Some(v)) = cache.get(bx as usize) {
        return *v;
    }
    let mut stack: Vec<(u32, bool)> = vec![(bx, false)];
    let mut guard = 0usize;
    while let Some((b, expanded)) = stack.pop() {
        guard += 1;
        if guard > st.boxes.len().saturating_mul(4).saturating_add(16) {
            break;
        }
        if cache.get(b as usize).is_some_and(|c| c.is_some()) {
            continue;
        }
        if !expanded {
            stack.push((b, true));
            for_each_intrinsic_child(st, b, |c| {
                if cache.get(c as usize).is_some_and(|v| v.is_none()) {
                    stack.push((c, false));
                }
            });
            continue;
        }
        let v = compute_content(st, cache, b);
        if let Some(slot) = cache.get_mut(b as usize) {
            *slot = Some(v);
        }
    }
    cache.get(bx as usize).copied().flatten().unwrap_or((0, 0))
}

fn for_each_intrinsic_child(st: &State, b: u32, mut f: impl FnMut(u32)) {
    let Some(lb) = st.bx(b) else { return };
    let mut c = lb.first_child;
    let mut n = 0usize;
    while c != NONE && n <= st.boxes.len() {
        f(c);
        c = st.bx(c).map_or(NONE, |x| x.next_sibling);
        n += 1;
    }
    if let Some(ifc) = st.ifcs.get(lb.ifc as usize) {
        for it in &ifc.items {
            if let ItemKind::Atomic(x) | ItemKind::Float(x) = it.kind {
                f(x);
            }
        }
    }
}

/// Margin-box `(min, max)` contribution of a child box (percentages ignored).
pub(crate) fn outer(st: &State, cache: &mut [Option<(i32, i32)>], bx: u32) -> (i32, i32) {
    let s = *st.style(bx);
    let e = edges(&s, 0);
    let px = |l: Length| match l {
        Length::Px(v) => v,
        _ => 0,
    };
    let pb = add(e.padding.horizontal(), e.border.horizontal());
    let margins = add(px(s.margin[1]), px(s.margin[3]));
    let replaced = st.bx(bx).is_some_and(|b| b.kind == BoxKind::Replaced);
    let attr_w = if replaced {
        crate::replaced::used_width(st, bx, 0)
    } else {
        None
    };
    let (mut lo, mut hi) = match (s.width, attr_w) {
        (Length::Px(v), _) => {
            let c = content_from_spec(&s, v, pb);
            (c, c)
        }
        (Length::Auto, Some(a)) => (a, a),
        _ => intrinsic(st, cache, bx),
    };
    // A non-replaced box with `aspect-ratio` and an automatic width takes its width from a
    // fixed height through the ratio, and stays within its min/max height converted the same
    // way (CSS Sizing 4 §5.1); its content can still make it wider.
    if let (Length::Auto, None, Some(r)) = (s.width, attr_w, box_ratio(&s)) {
        let pb_v = add(e.padding.vertical(), e.border.vertical());
        let conv = |h: i32| ratio_convert(&s, r, content_from_spec(&s, h, pb_v), false, pb_v, pb);
        if let Length::Px(h) = s.height {
            let t = conv(h);
            (lo, hi) = (lo.max(t), lo.max(t));
        }
        if let Length::Px(h) = s.max_height {
            let t = conv(h);
            hi = hi.min(t).max(lo.min(t));
        }
        if let Length::Px(h) = s.min_height {
            let t = conv(h);
            (lo, hi) = (lo.max(t), hi.max(t));
        }
    }
    // A compressible replaced element (CSS Sizing 3 §5.2.2: images and the like) with a
    // percentage `width` or `max-width` resolves it against zero for its min-content
    // contribution, so `img { max-width: 100% }` never props its container open.
    let pct =
        |l: Length| matches!(l, Length::Percent(_)) || matches!(l, Length::Calc(_, p) if p != 0);
    if replaced && (pct(s.width) || pct(s.max_width)) {
        lo = 0;
    }
    let fixed_cb = Some(0);
    if matches!(s.max_width, Length::Px(_)) || matches!(s.min_width, Length::Px(_)) {
        lo = clamp_width(&s, lo, fixed_cb, pb);
        hi = clamp_width(&s, hi, fixed_cb, pb);
    }
    let extra = add(pb, margins);
    (add(lo, extra).max(0), add(hi, extra).max(0))
}

fn compute_content(st: &State, cache: &mut [Option<(i32, i32)>], b: u32) -> (i32, i32) {
    let Some(lb) = st.bx(b) else { return (0, 0) };
    if let Some(v) = crate::flex::intrinsic_content(st, cache, b) {
        return v; // a flex container (WP-L2)
    }
    if let Some(v) = crate::grid::intrinsic_content(st, cache, b) {
        return v; // a grid container
    }
    // Tables size from their columns (WP-L3); every descendant is already in `cache`.
    if crate::flow::route(st.style_at(lb.style)) == crate::flow::Route::Table {
        return crate::table::content_widths(st, cache, b);
    }
    let mut min = 0;
    let mut max = 0;
    let mut c = lb.first_child;
    let mut n = 0usize;
    while c != NONE && n <= st.boxes.len() {
        let (lo, hi) = outer(st, cache, c);
        min = min.max(lo);
        max = max.max(hi);
        c = st.bx(c).map_or(NONE, |x| x.next_sibling);
        n += 1;
    }
    if let Some(ifc) = st.ifcs.get(lb.ifc as usize) {
        let (lo, hi) = ifc_intrinsic(st, cache, ifc);
        min = min.max(lo);
        max = max.max(hi);
    }
    crate::multicol::intrinsic(st.style_at(lb.style), (min, max))
}

/// Inline content: min-content = widest unbreakable segment, max-content = widest line between
/// forced breaks. Trailing collapsible spaces do not count.
pub(crate) fn ifc_intrinsic(st: &State, cache: &mut [Option<(i32, i32)>], ifc: &Ifc) -> (i32, i32) {
    let mut min = 0i32;
    let mut max = 0i32;
    let mut seg = 0i32; // width of the current unbreakable segment
    let mut seg_trail = 0i32;
    let mut line = 0i32; // width of the current line (max-content)
    let mut line_trail = 0i32;
    let mut bi = 0usize;
    let breaks = &ifc.breaks;
    let flush_seg = |seg: &mut i32, trail: &mut i32, min: &mut i32| {
        *min = (*min).max(sub(*seg, *trail));
        *seg = 0;
        *trail = 0;
    };
    for it in &ifc.items {
        // Break opportunities at or before the start of this item end the segment.
        while bi < breaks.len() && breaks[bi] <= it.start {
            flush_seg(&mut seg, &mut seg_trail, &mut min);
            bi += 1;
        }
        match it.kind {
            ItemKind::Text {
                style,
                span_start,
                span_end,
                ..
            } => {
                let anywhere = st.style_at(style).overflow_wrap == OverflowWrap::Anywhere;
                let removable = it.ws != crate::style::WhiteSpace::Pre;
                let mut p = it.start;
                while p < it.end {
                    let next_b = breaks.get(bi).copied().filter(|&o| o < it.end);
                    let q = next_b.unwrap_or(it.end);
                    let w = text_width(ifc, (span_start, span_end), p, q);
                    let piece = ifc.text.get(p as usize..q as usize).unwrap_or("");
                    let trailing = piece.len() - piece.trim_end_matches(' ').len();
                    let tw = if removable && trailing > 0 {
                        text_width(ifc, (span_start, span_end), q - trailing as u32, q)
                    } else {
                        0
                    };
                    if trailing == piece.len() && removable {
                        seg_trail = add(seg_trail, w);
                        line_trail = add(line_trail, w);
                    } else {
                        seg_trail = tw;
                        line_trail = tw;
                    }
                    seg = add(seg, w);
                    line = add(line, w);
                    if anywhere {
                        // Any cluster may start a line: min-content is the widest glyph.
                        for s in ifc
                            .spans
                            .get(span_start as usize..span_end as usize)
                            .unwrap_or(&[])
                        {
                            for g in s.g0..s.g1 {
                                min = min.max(ifc.advances.get(g as usize).copied().unwrap_or(0));
                            }
                        }
                        seg = 0;
                        seg_trail = 0;
                    }
                    p = q;
                    if next_b.is_some() {
                        flush_seg(&mut seg, &mut seg_trail, &mut min);
                        bi += 1;
                    }
                }
            }
            ItemKind::Start { bx, cont } | ItemKind::End { bx, cont } => {
                if !cont {
                    let s = st.style(bx);
                    let e = edges(s, 0);
                    let w = if matches!(it.kind, ItemKind::Start { .. }) {
                        add(add(e.margin.left, e.border.left), e.padding.left)
                    } else {
                        add(add(e.margin.right, e.border.right), e.padding.right)
                    };
                    seg = add(seg, w);
                    line = add(line, w);
                }
            }
            ItemKind::Atomic(bx) => {
                let (lo, hi) = outer(st, cache, bx);
                seg = add(seg, lo);
                line = add(line, hi);
                seg_trail = 0;
                line_trail = 0;
            }
            ItemKind::Float(bx) => {
                // Floats sit side by side on the max-content line (a `clear` starts a new
                // one), as in browsers.
                let (lo, hi) = outer(st, cache, bx);
                min = min.max(lo);
                if st.style(bx).clear != crate::style::Clear::None {
                    max = max.max(sub(line, line_trail));
                    line = 0;
                    line_trail = 0;
                }
                line = add(line, hi);
            }
            ItemKind::Abs(_) => {}
            ItemKind::Break => {
                flush_seg(&mut seg, &mut seg_trail, &mut min);
                max = max.max(sub(line, line_trail));
                line = 0;
                line_trail = 0;
            }
        }
    }
    flush_seg(&mut seg, &mut seg_trail, &mut min);
    max = max.max(sub(line, line_trail));
    (min.max(0), max.max(min).max(0))
}

/// `min-content` / `max-content` values of `width`, `min-width` and `max-width` (CSS Sizing 3
/// §3.2) become lengths: a box's intrinsic widths do not depend on the available width, so
/// the keyword names one length for every layout. Each such box gets a style of its own (made
/// once, kept in `made` and updated in place when the intrinsic widths change); its
/// `size_keywords` stay, so the values can be computed again. Boxes are visited children
/// first (a child has a larger index than its parent), so an intrinsic width that depends on
/// a descendant's keyword sees the resolved length. `fit-content` depends on the available
/// width and is resolved by layout (`flow`, `flex`).
pub(crate) fn resolve_size_keywords(
    st: &mut State,
    cache: &mut [Option<(i32, i32)>],
    made: &mut std::collections::HashMap<u32, u32>,
) {
    use crate::style::SizeKeyword as K;
    let fixed = |k: Option<K>| matches!(k, Some(K::MinContent | K::MaxContent));
    for i in (0..st.boxes.len()).rev() {
        let Some(b) = st.boxes.get(i) else { continue };
        let style = b.style;
        let s = *st.style_at(style);
        let k = s.size_keywords;
        if !(fixed(k.width) || fixed(k.min_width) || fixed(k.max_width)) {
            continue;
        }
        let bx = i as u32;
        let (lo, hi) = intrinsic(st, cache, bx);
        let e = edges(&s, 0);
        let pb = match s.box_sizing {
            BoxSizing::ContentBox => 0,
            BoxSizing::BorderBox => add(e.padding.horizontal(), e.border.horizontal()),
        };
        let len = |kw: Option<K>, cur: Length| match kw {
            Some(K::MinContent) => Length::Px(add(lo, pb)),
            Some(K::MaxContent) => Length::Px(add(hi, pb)),
            _ => cur,
        };
        let mut ns = s;
        ns.width = len(k.width, s.width);
        ns.min_width = len(k.min_width, s.min_width);
        ns.max_width = len(k.max_width, s.max_width);
        let idx = match made.get(&bx).copied() {
            Some(idx) if (idx as usize) < st.styles.len() => {
                st.styles[idx as usize] = ns;
                idx
            }
            _ => {
                let idx = st.styles.len() as u32;
                let id = st
                    .style_ids
                    .get(style as usize)
                    .copied()
                    .unwrap_or(crate::style::StyleId::ANONYMOUS);
                let font = st.font_of(style);
                st.styles.push(ns);
                st.style_ids.push(id);
                if st.style_font.len() == idx as usize {
                    st.style_font.push(font);
                }
                made.insert(bx, idx);
                idx
            }
        };
        if let Some(b) = st.boxes.get_mut(i) {
            b.style = idx;
        }
    }
}
