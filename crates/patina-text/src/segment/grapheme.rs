//! Extended grapheme cluster boundaries (UAX #29, Unicode 18.0.0).
//!
//! Rules as numbered in `GraphemeBreakTest.html`: GB3–GB5 (CR, LF, controls), GB6–GB8 (Hangul),
//! GB9/9a/9b (Extend, ZWJ, SpacingMark, Prepend), GB9c (Indic conjuncts), GB11 (emoji ZWJ
//! sequences), GB12/13 (regional indicator pairs).
//!
//! Every rule only looks back inside the current cluster, so scanning can restart with fresh
//! state at any boundary.

use crate::linebreak::props::{Gcb, InCb, props};

/// State of the cluster being scanned, as of the last character.
#[derive(Clone, Copy)]
struct State {
    prev: Gcb,
    /// Odd number of consecutive regional indicators ending at the last character.
    ri_odd: bool,
    /// The cluster so far ends with `ExtPict Extend*`.
    pict: bool,
    /// The cluster so far ends with `ExtPict Extend* ZWJ`.
    pict_zwj: bool,
    /// The last character that is not InCB=Extend is InCB=Linker.
    linked: bool,
}

impl State {
    fn new(c: char) -> Self {
        let p = props(c);
        let gcb = p.gcb();
        State {
            prev: gcb,
            ri_odd: gcb == Gcb::RegionalIndicator,
            pict: p.ext_pict(),
            pict_zwj: false,
            linked: p.incb() == InCb::Linker,
        }
    }

    /// Is there a boundary between the last character and `c`? Updates the state with `c`.
    fn step(&mut self, c: char) -> bool {
        let p = props(c);
        let cur = p.gcb();
        let incb = p.incb();
        let prev = self.prev;
        let brk = if prev == Gcb::Cr && cur == Gcb::Lf {
            false // GB3
        } else if matches!(prev, Gcb::Control | Gcb::Cr | Gcb::Lf)
            || matches!(cur, Gcb::Control | Gcb::Cr | Gcb::Lf)
        {
            true // GB4, GB5
        } else {
            let join = (prev == Gcb::L && matches!(cur, Gcb::L | Gcb::V | Gcb::Lv | Gcb::Lvt)) // GB6
                || (matches!(prev, Gcb::Lv | Gcb::V) && matches!(cur, Gcb::V | Gcb::T)) // GB7
                || (matches!(prev, Gcb::Lvt | Gcb::T) && cur == Gcb::T) // GB8
                || matches!(cur, Gcb::Extend | Gcb::Zwj | Gcb::SpacingMark) // GB9, GB9a
                || prev == Gcb::Prepend // GB9b
                || (self.linked && incb == InCb::Consonant) // GB9c
                || (self.pict_zwj && p.ext_pict()) // GB11
                || (self.ri_odd && cur == Gcb::RegionalIndicator); // GB12, GB13
            !join // GB999
        };

        // Update the state for `c`.
        let ri_odd = cur == Gcb::RegionalIndicator && !(self.ri_odd && !brk);
        let pict_zwj = self.pict && cur == Gcb::Zwj && !brk;
        let pict = if brk {
            p.ext_pict()
        } else {
            p.ext_pict() || (self.pict && cur == Gcb::Extend)
        };
        let linked = match incb {
            InCb::Linker => true,
            InCb::Extend if !brk => self.linked,
            _ => false,
        };
        *self = State {
            prev: cur,
            ri_odd,
            pict,
            pict_zwj,
            linked,
        };
        brk
    }
}

/// End (exclusive byte offset) of the grapheme cluster that starts at `from`, which must be a
/// boundary. Returns `text.len()` at the end of the text and for an invalid `from`.
pub(crate) fn next_boundary(text: &str, from: usize) -> usize {
    let Some(rest) = text.get(from..) else {
        return text.len();
    };
    let mut chars = rest.char_indices();
    let Some((_, first)) = chars.next() else {
        return text.len();
    };
    let mut state = State::new(first);
    for (i, c) in chars {
        if state.step(c) {
            return from + i;
        }
    }
    text.len()
}

/// Grapheme cluster boundaries of `text`, in order: every byte offset after a cluster,
/// ending with `text.len()` (nothing for empty text). Offset 0 is not reported.
pub(crate) fn boundaries(text: &str, mut emit: impl FnMut(usize)) {
    let mut pos = 0;
    while pos < text.len() {
        let end = next_boundary(text, pos);
        if end <= pos {
            break;
        }
        emit(end);
        pos = end;
    }
}
