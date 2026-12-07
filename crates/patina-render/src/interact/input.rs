//! Input dispatch: pointer, keyboard and focus events to links, selection and controls.

use patina_ipc::types::InputEvent;

use crate::output::PageOutput;
use crate::page::Page;

impl Page {
    /// Handle one input event at root scroll `scroll_y` (CSS px). P0 stub: ignores input.
    pub fn handle_input(&mut self, event: &InputEvent, scroll_y: i32) -> Vec<PageOutput> {
        let _ = (event, scroll_y);
        Vec::new()
    }
}
