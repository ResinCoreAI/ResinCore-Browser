//! `position: relative | absolute | fixed | sticky` (phase-3 design §6.1, WP-L1).
//!
//! WP-L0 routes positioned boxes here; the functions are still stubs, so positioned boxes keep
//! their phase-2 layout (`sticky` behaves as `relative`).

use crate::flow::Engine;

/// The visual offset of the positioned box in frame `fi` (`position` other than `static`,
/// or `sticky`), called when its size is final.
///
/// `None` makes the caller use the CSS 2.1 §9.4.3 relative offset for `position: relative`
/// (and for `sticky`, which phase 2 lays out as `relative`), the phase-2 behavior.
pub(crate) fn offset(_engine: &Engine<'_>, _fi: usize) -> Option<(i32, i32)> {
    None
}

/// Lay out the absolutely positioned box of `engine.abs[entry]`, whose containing block is
/// frame `fi`, called when that containing block is done.
///
/// Return `true` when this function has handled the entry (it then pushes the box's frame or
/// places it itself); `false` makes the caller use the phase-2 code (CSS 2.1 §10.3.7 and
/// §10.6.4 against the padding box of `fi`).
pub(crate) fn layout_out_of_flow(_engine: &mut Engine<'_>, _fi: usize, _entry: usize) -> bool {
    false
}
