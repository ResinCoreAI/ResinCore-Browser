//! Flexbox, CSS Flexbox Level 1 (phase-3 design §6.1, WP-L2).
//!
//! WP-L0 routes boxes here (see `flow::Route`); the module is still a stub, so every flex
//! container keeps its phase-2 block layout.

use crate::flow::Engine;

/// Lay out the contents of the flex container in frame `fi` (a box whose
/// `display_inside` is `Flex`), called when the frame starts.
///
/// Return `true` when this function has taken the frame over (it then sets the frame's phase,
/// as `Engine::start_frame` does for flow content); `false` makes the caller lay the
/// contents out as block flow, the phase-2 behavior.
pub(crate) fn layout(_engine: &mut Engine<'_>, _fi: usize) -> bool {
    false
}
