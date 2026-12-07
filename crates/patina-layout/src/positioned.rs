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

use patina_dom::NodeId;

use crate::flow::Engine;
use crate::geom::{Edges, Rect, add, sub};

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
    /// Content box (relative to the border box) of replaced boxes with known content, by
    /// intermediate fragment.
    pub replaced: HashMap<u32, Rect>,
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
        margin: f.margin,
        insets,
    };
    if insets.iter().any(Option::is_some) && engine.ext.sticky.len() < 1 << 20 {
        engine.ext.sticky.push(rec);
    }
    Some((0, 0))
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
