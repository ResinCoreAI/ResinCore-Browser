//! `overflow` and scroll containers (phase-3 design §6.1, WP-L1).
//!
//! - Each axis clips on its own (`overflow-x` / `overflow-y`, CSS Overflow 3): the clip of a
//!   box that clips only one axis reaches [`FAR`] beyond its padding box on the other.
//! - `hidden`, `scroll` and `auto` make a scroll container: a block formatting context root
//!   whose [`crate::ScrollInfo`] carries the scroll offset (set with
//!   `LayoutState::set_scroll_offset`, clamped here) and the scroll range. `clip` clips
//!   without scrolling and without a new formatting context.
//! - The root element's `overflow`, or `<body>`'s when the root's is `visible`, applies to the
//!   viewport (CSS Overflow 3 §3.3): those boxes do not clip. The viewport scrolls vertically
//!   through the page's root scroll offset, never through this module.
//! - No scrollbars are drawn and none take space (the phase-3 shell scrolls with wheel and
//!   keys).

use crate::boxtree::{BoxKind, NONE, State};
use crate::flow::{Engine, IFrag, IKind};
use crate::geom::{MAX_COORD, Rect, add, sub};
use crate::style::{LayoutStyle, Overflow, OverflowAxis};

/// How far a clip reaches on an axis that does not clip.
pub(crate) const FAR: i32 = MAX_COORD;

/// `overflow` of box `parent`'s child (`is_body` if it is `<body>`) propagates to the
/// viewport: the child is the root element, or `<body>` under a root whose `overflow` is
/// `visible` on both axes.
pub(crate) fn propagates(st: &State, parent: u32, is_body: bool) -> bool {
    let Some(p) = st.bx(parent) else { return false };
    if p.kind == BoxKind::Viewport {
        return true;
    }
    is_body
        && st.propagated.len() == 1
        && st.propagated.first() == Some(&parent)
        && !st.style(parent).clips()
}

/// The axes `s` clips (x, y).
pub(crate) fn clip_axes(s: &LayoutStyle) -> (bool, bool) {
    if s.overflow != Overflow::Visible {
        return (true, true);
    }
    (
        s.overflow_x != OverflowAxis::Visible,
        s.overflow_y != OverflowAxis::Visible,
    )
}

/// `s` makes a scroll container.
pub(crate) fn is_scroll_container(s: &LayoutStyle) -> bool {
    let scrolls = |a: OverflowAxis| {
        matches!(
            a,
            OverflowAxis::Hidden | OverflowAxis::Scroll | OverflowAxis::Auto
        )
    };
    scrolls(s.overflow_x)
        || scrolls(s.overflow_y)
        || (s.overflow == Overflow::Hidden
            && s.overflow_x == OverflowAxis::Visible
            && s.overflow_y == OverflowAxis::Visible)
}

/// `overflow` (a scroll container) or `display: flow-root` makes the block box of `s` a
/// formatting context root.
pub(crate) fn makes_bfc(s: &LayoutStyle) -> bool {
    is_scroll_container(s)
        || s.display_inside == crate::style::DisplayInside::FlowRoot
        || s.is_multicol()
}

/// Box `bx` clips its content (it is not one whose `overflow` went to the viewport).
fn box_clips(st: &State, bx: u32) -> Option<(bool, bool)> {
    if bx == NONE || st.propagated.contains(&bx) {
        return None;
    }
    let (x, y) = clip_axes(st.style(bx));
    (x || y).then_some((x, y))
}

/// The clip of intermediate fragment `f` at absolute border-box origin (`ax`, `ay`): its
/// padding box on the clipped axes.
pub(crate) fn clip_rect(engine: &Engine<'_>, f: &IFrag, ax: i32, ay: i32) -> Option<Rect> {
    if !matches!(f.kind, IKind::Box { .. }) {
        return None;
    }
    // Fragments without a box (L2/L3 helpers, the viewport) keep the phase-2 flag.
    let (cx, cy) = if f.bx == NONE {
        if !f.clip {
            return None;
        }
        (true, true)
    } else {
        box_clips(engine.st, f.bx)?
    };
    let pad = Rect::new(
        add(ax, f.border.left),
        add(ay, f.border.top),
        sub(f.w, f.border.horizontal()).max(0),
        sub(f.h, f.border.vertical()).max(0),
    );
    let (x, w) = if cx {
        (pad.x, pad.width)
    } else {
        (sub(pad.x, FAR), FAR.saturating_mul(2))
    };
    let (y, h) = if cy {
        (pad.y, pad.height)
    } else {
        (sub(pad.y, FAR), FAR.saturating_mul(2))
    };
    Some(Rect::new(x, y, w, h))
}

/// `true` if intermediate fragment `f` is a scroll container.
pub(crate) fn scrolls(engine: &Engine<'_>, f: &IFrag) -> bool {
    matches!(f.kind, IKind::Box { .. })
        && box_clips(engine.st, f.bx).is_some()
        && is_scroll_container(engine.st.style(f.bx))
}
