//! Stacking contexts and paint order, CSS 2.1 Appendix E (phase-3 design §6.1, WP-L1).
//!
//! Layout does not reorder fragments: the fragment tree keeps containing-block parentage
//! (which decides clipping) and [`annotate`] fills [`FragmentPaint`] on every fragment so
//! paint can order them:
//!
//! - the [`PaintLayer`] of each fragment (block background, inline content, atomic inline,
//!   float, positioned with `z-index: auto`, stacking context);
//! - for positioned boxes and stacking contexts, the fragment of the stacking context they
//!   belong to, found through **box-tree** ancestry (an absolutely positioned box whose
//!   containing block lies outside an `opacity: 0.5` ancestor still paints inside it);
//! - the tree order (box index, which is document order) that ties are kept in;
//! - `z-index`, group opacity, `fixed`, scroll container data, sticky constraints and the
//!   content box of replaced elements (filled by the `overflow`, `positioned` and `replaced`
//!   parts of this pass).
//!
//! It also recomputes the document height: content clipped on the y axis by an ancestor
//! counts only up to the clip, and fixed boxes do not extend the document.
//!
//! A box is a stacking context when it is positioned with an integer `z-index`, has
//! `opacity` below 1, or is `fixed` or `sticky`. Everything is iterative and linear in the
//! number of boxes and fragments.

use crate::boxtree::{BoxKind, ItemKind, NONE, Placement, State};
use crate::flow::Engine;
use crate::fragment::{
    Fragment, FragmentKind, FragmentPaint, NO_FRAGMENT, PaintLayer, ScrollInfo, StickyInfo,
};
use crate::geom::{Rect, add, clamp, sub};
use crate::overflow::FAR;
use crate::style::Display;

/// Box-tree parent of every box ([`NONE`] for the viewport): block children through the
/// child links, inline-level boxes through the inline formatting context items (nested in
/// the inline box open around them).
fn box_parents(st: &State) -> Vec<u32> {
    let n = st.boxes.len();
    let mut parent = vec![NONE; n];
    let mut open: Vec<u32> = Vec::new();
    for (i, b) in st.boxes.iter().enumerate() {
        let i = i as u32;
        let mut c = b.first_child;
        let mut guard = 0usize;
        while c != NONE && guard <= n {
            if let Some(slot) = parent.get_mut(c as usize) {
                if *slot == NONE {
                    *slot = i;
                }
            }
            c = st.bx(c).map_or(NONE, |x| x.next_sibling);
            guard += 1;
        }
        let Some(ifc) = st.ifcs.get(b.ifc as usize) else {
            continue;
        };
        open.clear();
        for it in &ifc.items {
            let set = |parent: &mut Vec<u32>, x: u32, p: u32| {
                if let Some(slot) = parent.get_mut(x as usize) {
                    if *slot == NONE && x != p {
                        *slot = p;
                    }
                }
            };
            let here = open.last().copied().unwrap_or(i);
            match it.kind {
                ItemKind::Start { bx, .. } => {
                    set(&mut parent, bx, here);
                    open.push(bx);
                }
                ItemKind::End { bx, .. } => {
                    if let Some(k) = open.iter().rposition(|&o| o == bx) {
                        open.truncate(k);
                    }
                }
                ItemKind::Atomic(x) | ItemKind::Float(x) | ItemKind::Abs(x) => {
                    set(&mut parent, x, here);
                }
                _ => {}
            }
        }
    }
    parent
}

/// Which boxes are flex items (WP-L2): in-flow children of a flex container.
fn flex_items(st: &State, parent: &[u32]) -> Vec<bool> {
    (0..st.boxes.len())
        .map(|i| {
            let p = parent.get(i).copied().unwrap_or(NONE);
            p != NONE
                && (crate::flex::is_flex_container(st, p) || crate::grid::is_grid_container(st, p))
                && st
                    .bx(i as u32)
                    .is_some_and(|b| !matches!(b.placement, Placement::Absolute | Placement::Fixed))
        })
        .collect()
}

/// Order-modified document order of every box (WP-L2): a preorder walk of the box tree in
/// which the children of a flex container are visited by `order` (absolutely positioned
/// children count as `order: 0`, CSS Flexbox 1 §5.4), ties kept in document order. `None`
/// when no flex item has a non-zero `order`: the box index is then the order.
fn order_ranks(st: &State, parent: &[u32], flex_item: &[bool]) -> Option<Vec<u32>> {
    let n = st.boxes.len();
    let key = |i: usize| -> i32 {
        if flex_item.get(i).copied().unwrap_or(false) {
            st.bx(i as u32).map_or(0, |b| st.style_at(b.style).order)
        } else {
            0
        }
    };
    if !(0..n).any(|i| key(i) != 0) {
        return None;
    }
    // Children of each box in index (document) order, as a compressed list.
    let mut start = vec![0u32; n + 1];
    for &p in parent.iter().take(n) {
        if let Some(s) = start.get_mut(p as usize + 1) {
            *s += 1;
        }
    }
    for i in 0..n {
        start[i + 1] += start[i];
    }
    let mut fill = start.clone();
    let mut kids = vec![NONE; n];
    for (i, &p) in parent.iter().enumerate().take(n) {
        if let Some(f) = fill.get_mut(p as usize) {
            if let Some(slot) = kids.get_mut(*f as usize) {
                *slot = i as u32;
            }
            *f += 1;
        }
    }
    for p in 0..n {
        if crate::flex::is_flex_container(st, p as u32)
            || crate::grid::is_grid_container(st, p as u32)
        {
            let (a, b) = (start[p] as usize, start[p + 1] as usize);
            if let Some(list) = kids.get_mut(a..b) {
                list.sort_by_key(|&c| key(c as usize));
            }
        }
    }
    let mut rank = vec![NONE; n];
    let mut next = 0u32;
    let mut stack: Vec<u32> = Vec::new();
    for root in 0..n {
        if parent.get(root).copied().unwrap_or(NONE) != NONE || rank[root] != NONE {
            continue;
        }
        stack.push(root as u32);
        while let Some(b) = stack.pop() {
            let Some(slot) = rank.get_mut(b as usize) else {
                continue;
            };
            if *slot != NONE {
                continue;
            }
            *slot = next;
            next += 1;
            let (a, e) = (start[b as usize] as usize, start[b as usize + 1] as usize);
            if let Some(list) = kids.get(a..e) {
                stack.extend(list.iter().rev().copied());
            }
        }
    }
    // Boxes the walk did not reach (none expected) follow in index order.
    for r in &mut rank {
        if *r == NONE {
            *r = next;
            next += 1;
        }
    }
    Some(rank)
}

/// Box `bx` establishes a stacking context. A flex item with an integer `z-index` does even
/// when it is not positioned (CSS Flexbox 1 §4.3).
fn is_context(st: &State, bx: u32, flex_item: &[bool]) -> bool {
    let Some(b) = st.bx(bx) else { return false };
    if b.kind == BoxKind::Viewport {
        return true;
    }
    let s = st.style_at(b.style);
    let item = flex_item.get(bx as usize).copied().unwrap_or(false);
    b.placement == Placement::Fixed
        || s.opacity < 255
        || s.transformed
        || s.sticky
        || ((s.is_positioned() || item) && s.z_index.is_some())
}

/// Paint layer of a box fragment generated by `bx`. Flex items paint as inline blocks
/// (CSS Flexbox 1 §4.3).
fn layer_of(st: &State, bx: u32, flex_item: &[bool]) -> PaintLayer {
    let Some(b) = st.bx(bx) else {
        return PaintLayer::Block;
    };
    let s = st.style_at(b.style);
    if b.kind == BoxKind::Viewport {
        return PaintLayer::Block;
    }
    if is_context(st, bx, flex_item) {
        return PaintLayer::Context;
    }
    if s.is_positioned() {
        return PaintLayer::Positioned;
    }
    if b.placement.is_float() {
        return PaintLayer::Float;
    }
    if flex_item.get(bx as usize).copied().unwrap_or(false) {
        return PaintLayer::Atomic;
    }
    match b.kind {
        BoxKind::Inline => PaintLayer::Inline,
        BoxKind::Atomic => PaintLayer::Atomic,
        BoxKind::Replaced if matches!(s.display, Display::Inline | Display::InlineBlock) => {
            PaintLayer::Atomic
        }
        _ => PaintLayer::Block,
    }
}

/// Fill [`Fragment::paint`] of the emitted fragments `out` (`ids[i]` is the intermediate
/// fragment of `out[i]`, `origin[i]` its absolute origin) and recompute the document height
/// into `content_h`.
pub(crate) fn annotate(
    engine: &Engine<'_>,
    out: &mut [Fragment],
    ids: &[u32],
    origin: &[(i32, i32)],
    content_h: &mut i32,
) {
    let st = engine.st;
    let n = out.len();
    // Output index of each intermediate fragment, and of each box's first fragment.
    let mut out_of = vec![NONE; engine.frags.len()];
    let mut first_of_box = vec![NONE; st.boxes.len()];
    for (i, &fid) in ids.iter().enumerate() {
        if let Some(slot) = out_of.get_mut(fid as usize) {
            *slot = i as u32;
        }
        let bx = engine.frags.get(fid as usize).map_or(NONE, |f| f.bx);
        if let Some(slot) = first_of_box.get_mut(bx as usize) {
            if *slot == NONE {
                *slot = i as u32;
            }
        }
    }
    // Parent of each output fragment.
    let mut parent = vec![NONE; n];
    for (i, f) in out.iter().enumerate() {
        for c in f.children.clone() {
            if let Some(slot) = parent.get_mut(c as usize) {
                *slot = i as u32;
            }
        }
    }

    // Stacking context owner of each box (memoized walk up the box tree).
    let bparent = box_parents(st);
    let flex_item = flex_items(st, &bparent);
    let ranks = order_ranks(st, &bparent, &flex_item);
    let mut owner = vec![NONE; st.boxes.len()];
    let mut path: Vec<u32> = Vec::new();
    let mut owner_of = |bx: u32, owner: &mut Vec<u32>| -> u32 {
        path.clear();
        let mut cur = bparent.get(bx as usize).copied().unwrap_or(NONE);
        let mut found = 0u32;
        let mut guard = 0usize;
        while cur != NONE && guard <= st.boxes.len() {
            if is_context(st, cur, &flex_item) {
                found = cur;
                break;
            }
            if let Some(&o) = owner.get(cur as usize) {
                if o != NONE {
                    found = o;
                    break;
                }
            }
            path.push(cur);
            cur = bparent.get(cur as usize).copied().unwrap_or(NONE);
            guard += 1;
        }
        // `found` is the context box; boxes on the path share it as their owner.
        for &p in &path {
            if let Some(slot) = owner.get_mut(p as usize) {
                *slot = found;
            }
        }
        found
    };

    for i in 0..n {
        let fid = ids[i];
        let Some(f) = engine.frags.get(fid as usize) else {
            continue;
        };
        let mut p = FragmentPaint::default();
        match out[i].kind {
            FragmentKind::Text { .. } | FragmentKind::Marker { .. } => p.layer = PaintLayer::Inline,
            FragmentKind::Box { .. } if f.bx != NONE && i != 0 => {
                let bx = f.bx;
                p.layer = layer_of(st, bx, &flex_item);
                p.order = ranks
                    .as_ref()
                    .and_then(|r| r.get(bx as usize).copied())
                    .unwrap_or(bx);
                let s = st.style(bx);
                if p.layer == PaintLayer::Context {
                    p.z = s.z_index.unwrap_or(0);
                    p.opacity = s.opacity;
                }
                if matches!(p.layer, PaintLayer::Context | PaintLayer::Positioned) {
                    let ob = owner_of(bx, &mut owner);
                    let of = first_of_box.get(ob as usize).copied().unwrap_or(NONE);
                    // The viewport box has no fragment of its own index: the root is 0.
                    p.context = if of == NONE || of as usize >= n || of == i as u32 {
                        0
                    } else {
                        of
                    };
                }
                p.fixed = st.bx(bx).is_some_and(|b| b.placement == Placement::Fixed);
                if let Some((r, _)) = engine.ext.replaced.get(&fid) {
                    let (ax, ay) = origin[i];
                    p.replaced = Some(Rect::new(add(ax, r.x), add(ay, r.y), r.width, r.height));
                }
            }
            _ => {}
        }
        out[i].paint = p;
    }

    // Extents of each subtree (clipped by the clips inside it), bottom-up: children have
    // larger indices than their parent.
    let own_rect = |f: &Fragment| -> Rect {
        match &f.kind {
            FragmentKind::Box { border_box, .. } => *border_box,
            FragmentKind::Text {
                run,
                size_px,
                origin,
                ..
            } => {
                let s = (*size_px * 64.0) as i32;
                Rect::new(
                    origin.x,
                    sub(origin.y, s),
                    run.width().max(0),
                    add(s, s / 4),
                )
            }
            FragmentKind::Marker { rect, .. } => *rect,
        }
    };
    let mut sub_ext: Vec<Option<(i64, i64)>> = vec![None; n];
    for i in (0..n).rev() {
        let Some(p) = parent.get(i).copied().filter(|&p| p != NONE) else {
            continue;
        };
        let f = &out[i];
        let r = own_rect(f);
        let mut right = i64::from(r.x) + i64::from(r.width.max(0));
        let mut bottom = i64::from(r.y) + i64::from(r.height.max(0));
        if let Some((sr, sb)) = sub_ext[i] {
            let (cr, cb) = match f.clip {
                Some(c) => (i64::from(c.right()), i64::from(c.bottom())),
                None => (i64::MAX, i64::MAX),
            };
            right = right.max(sr.min(cr));
            bottom = bottom.max(sb.min(cb));
        }
        if out[i].paint.fixed {
            continue;
        }
        let slot = &mut sub_ext[p as usize];
        *slot = Some(match *slot {
            Some((a, b)) => (a.max(right), b.max(bottom)),
            None => (right, bottom),
        });
    }

    // Scroll containers.
    for i in 0..n {
        let fid = ids[i];
        let Some(f) = engine.frags.get(fid as usize) else {
            continue;
        };
        if !crate::overflow::scrolls(engine, f) {
            continue;
        }
        let Some(clip) = out[i].clip else { continue };
        let (er, eb) = sub_ext[i].unwrap_or((0, 0));
        let max_x = if clip.width >= FAR {
            0
        } else {
            clamp(er - i64::from(clip.right())).max(0)
        };
        let max_y = if clip.height >= FAR {
            0
        } else {
            clamp(eb - i64::from(clip.bottom())).max(0)
        };
        let want = out[i]
            .node
            .and_then(|nd| engine.ext.scroll.get(&nd).copied())
            .unwrap_or((0, 0));
        out[i].paint.scroll = Some(ScrollInfo {
            offset: (want.0.clamp(0, max_x), want.1.clamp(0, max_y)),
            max: (max_x, max_y),
        });
    }

    // Sticky boxes.
    for rec in &engine.ext.sticky {
        let (Some(&si), Some(&ci)) = (
            out_of.get(rec.frag as usize),
            out_of.get(rec.cb_frag as usize),
        ) else {
            continue;
        };
        if si == NONE || ci == NONE {
            continue;
        }
        let Some(FragmentKind::Box { border_box, .. }) = out.get(ci as usize).map(|f| &f.kind)
        else {
            continue;
        };
        let mut limit = crate::positioned::sticky_limit(rec, *border_box);
        // A containing block that is the scroll container itself reaches as far as its
        // scrollable content (browsers agree): a header sticks through the whole list.
        if let Some(s) = out.get(ci as usize).and_then(|f| f.paint.scroll) {
            limit.width = limit.width.saturating_add(s.max.0);
            limit.height = limit.height.saturating_add(s.max.1);
        }
        // Nearest scroll container ancestor.
        let mut a = parent.get(si as usize).copied().unwrap_or(NONE);
        let mut guard = 0usize;
        while a != NONE && guard <= n {
            if out
                .get(a as usize)
                .is_some_and(|f| f.paint.scroll.is_some())
            {
                break;
            }
            a = parent.get(a as usize).copied().unwrap_or(NONE);
            guard += 1;
        }
        if let Some(f) = out.get_mut(si as usize) {
            f.paint.sticky = Some(StickyInfo {
                insets: rec.insets,
                limit,
                scroller: if a == NONE { NO_FRAGMENT } else { a },
            });
        }
    }

    // Document height: content clipped on the y axis counts up to the clip; fixed boxes do
    // not count.
    let mut limit: Vec<i64> = vec![i64::MAX; n];
    let mut h = i64::from(engine.vh);
    for i in 1..n {
        let p = parent[i];
        let mut lim = limit.get(p as usize).copied().unwrap_or(i64::MAX);
        if let Some(pf) = out.get(p as usize) {
            if let Some(c) = pf.clip {
                if c.height < FAR {
                    lim = lim.min(i64::from(c.bottom()));
                }
            }
        }
        if out[i].paint.fixed {
            lim = i64::MIN;
        }
        limit[i] = lim;
        let bottom = engine
            .frags
            .get(ids[i] as usize)
            .map_or(0, |f| i64::from(add(origin[i].1, f.bottom)));
        h = h.max(bottom.min(lim));
    }
    *content_h = clamp(h);
}
