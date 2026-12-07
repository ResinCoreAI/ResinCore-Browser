//! `position: relative | absolute | fixed | sticky` (phase-3 design §6.1, WP-L1).
//!
//! - `relative`: CSS 2.1 §9.4.3 offset (the phase-2 code in `flow`).
//! - `absolute`: CSS 2.1 §10.3.7 / §10.6.4 against the padding box of the containing block,
//!   the nearest positioned ancestor (the phase-2 code in `flow`); the static position is
//!   recorded where the box would have been in flow.
//! - `fixed`: the same equations against the initial containing block (the viewport). The
//!   fragment is marked [`crate::FragmentPaint::fixed`]: paint does not move it, or anything
//!   it contains, with the root scroll offset.
//! - `sticky`: laid out in flow with no offset; [`offset`] records the constraints
//!   ([`crate::StickyInfo`]): the insets, the containing block's content box minus the box's
//!   margins, and the nearest scroll container. Paint computes the offset for the current
//!   scroll position (CSS Positioned Layout 3 §3.4), so scrolling needs no relayout.

use std::collections::HashMap;

use resincore_dom::NodeId;

use crate::boxtree::State;
use crate::flow::Engine;
use crate::geom::{Edges, Rect, add, sub};
use crate::style::Position;

/// A sticky box seen during layout, resolved into [`crate::StickyInfo`] when the fragment
/// tree is emitted (its containing block's size is final only then).
#[derive(Clone, Copy, Debug)]
pub(crate) struct StickyRec {
    /// Intermediate fragment of the sticky box.
    pub frag: u32,
    /// Intermediate fragment of its containing block.
    pub cb_frag: u32,
    /// Border + padding of the containing block (border box to content box).
    pub cb_inset: Edges,
    /// The sticky box's margins.
    pub margin: Edges,
    /// Resolved `top`, `right`, `bottom`, `left`.
    pub insets: [Option<i32>; 4],
}

/// Per-pass data of the WP-L1 modules, kept in [`Engine::ext`].
#[derive(Debug)]
pub(crate) struct Ext<'s> {
    /// Scroll offsets by element (from `LayoutState`).
    pub scroll: &'s HashMap<NodeId, (i32, i32)>,
    /// Sticky boxes in layout order.
    pub sticky: Vec<StickyRec>,
    /// Content box (relative to the border box) of replaced boxes sized as replaced, by
    /// intermediate fragment, and whether their content is known (then the alt text is not
    /// shown).
    pub replaced: HashMap<u32, (Rect, bool)>,
}

impl<'s> Ext<'s> {
    pub(crate) fn new(scroll: &'s HashMap<NodeId, (i32, i32)>) -> Self {
        Ext {
            scroll,
            sticky: Vec::new(),
            replaced: HashMap::new(),
        }
    }
}

/// The visual offset of the positioned box in frame `fi`, called when its size is final.
///
/// `None` makes the caller use the CSS 2.1 §9.4.3 relative offset for `position: relative`.
/// A sticky box gets `(0, 0)` here; its constraints are recorded for paint.
pub(crate) fn offset(engine: &mut Engine<'_>, fi: usize) -> Option<(i32, i32)> {
    let st = engine.st;
    let f = &engine.frames[fi];
    let s = st.style(f.bx);
    if !s.sticky {
        return None;
    }
    // The containing block of an in-flow (or atomic inline) sticky box is the block container
    // whose frame is right below it.
    let parent = fi.checked_sub(1).and_then(|p| engine.frames.get(p));
    let Some(p) = parent else {
        return Some((0, 0));
    };
    let cb_h = f.cb_h.unwrap_or(engine.vh);
    let insets = [
        s.inset[0].resolve(cb_h),
        s.inset[1].resolve(f.cb_w),
        s.inset[2].resolve(cb_h),
        s.inset[3].resolve(f.cb_w),
    ];
    let rec = StickyRec {
        frag: f.frag,
        cb_frag: p.frag,
        cb_inset: Edges {
            top: add(p.border.top, p.padding.top),
            right: add(p.border.right, p.padding.right),
            bottom: add(p.border.bottom, p.padding.bottom),
            left: add(p.border.left, p.padding.left),
        },
        // `auto` margins count as 0 here (they only placed the box; browsers agree).
        margin: {
            let m = |i: usize, used: i32| {
                if s.margin.get(i) == Some(&crate::style::Length::Auto) {
                    0
                } else {
                    used
                }
            };
            Edges {
                top: m(0, f.margin.top),
                right: m(1, f.margin.right),
                bottom: m(2, f.margin.bottom),
                left: m(3, f.margin.left),
            }
        },
        insets,
    };
    if insets.iter().any(Option::is_some) && engine.ext.sticky.len() < 1 << 20 {
        engine.ext.sticky.push(rec);
    }
    Some((0, 0))
}

/// Most block-level boxes inside relatively positioned inline boxes that are recorded.
const MAX_INLINE_REL: usize = 1 << 16;

/// Record the relatively positioned boxes among `inlines` (open inline boxes, outermost
/// first) around block-level box `bx`.
pub(crate) fn note_inline_rel(st: &mut State, inlines: &[u32], bx: u32) {
    let rel: Vec<u32> = inlines
        .iter()
        .copied()
        .filter(|&ib| st.style(ib).position == Position::Relative)
        .take(64)
        .collect();
    if !rel.is_empty() && st.inline_rel.len() < MAX_INLINE_REL {
        st.inline_rel.insert(bx, rel);
    }
}

/// `rel` plus the relative offsets of the inline boxes around block-level box `bx` (CSS 2.1
/// §9.2.1.1: their translation also moves the block). The inlines' insets resolve against the
/// same containing block as the block's.
pub(crate) fn add_inline_rel(
    st: &State,
    bx: u32,
    rel: (i32, i32),
    cb_w: i32,
    cb_h: Option<i32>,
) -> (i32, i32) {
    let Some(list) = st.inline_rel.get(&bx) else {
        return rel;
    };
    list.iter().fold(rel, |(x, y), &ib| {
        let (dx, dy) = crate::flow::relative_offset(st.style(ib), cb_w, cb_h);
        (add(x, dx), add(y, dy))
    })
}

/// Lay out the absolutely positioned box of `engine.abs[entry]`, whose containing block is
/// frame `fi`, called when that containing block is done.
///
/// Return `true` when this function has handled the entry (it then pushes the box's frame or
/// places it itself); `false` makes the caller use the phase-2 code (CSS 2.1 §10.3.7 and
/// §10.6.4 against the padding box of `fi`), which covers `absolute` and `fixed`.
pub(crate) fn layout_out_of_flow(_engine: &mut Engine<'_>, _fi: usize, _entry: usize) -> bool {
    false
}

/// The [`crate::StickyInfo::limit`] of `rec` given the absolute border box of its containing
/// block: the content box minus the sticky box's margins.
pub(crate) fn sticky_limit(rec: &StickyRec, cb_border_box: Rect) -> Rect {
    let x0 = add(add(cb_border_box.x, rec.cb_inset.left), rec.margin.left);
    let y0 = add(add(cb_border_box.y, rec.cb_inset.top), rec.margin.top);
    let x1 = sub(
        sub(cb_border_box.right(), rec.cb_inset.right),
        rec.margin.right,
    );
    let y1 = sub(
        sub(cb_border_box.bottom(), rec.cb_inset.bottom),
        rec.margin.bottom,
    );
    Rect::new(x0, y0, sub(x1, x0).max(0), sub(y1, y0).max(0))
}
