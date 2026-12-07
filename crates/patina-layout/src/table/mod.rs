//! Tables, CSS 2.1 §17 (phase-3 design §6.1, WP-L3).
//!
//! WP-L0 routes boxes here (see `flow::Route`); the module is still a stub, so every table
//! keeps its phase-2 layout as nested blocks.

use crate::flow::Engine;

/// Lay out the contents of the table in frame `fi` (a box whose `display_inside` is
/// `Table`), called when the frame starts.
///
/// Return `true` when this function has taken the frame over (it then sets the frame's phase,
/// as `Engine::start_frame` does for flow content); `false` makes the caller lay the
/// contents out as block flow, the phase-2 behavior.
pub(crate) fn layout(_engine: &mut Engine<'_>, _fi: usize) -> bool {
    false
}
