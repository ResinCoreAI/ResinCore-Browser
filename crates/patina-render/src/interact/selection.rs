//! Text selection and copy (design §8).

use crate::page::Page;

/// Current selection.
#[derive(Debug, Default)]
pub(crate) struct SelectionState {}

impl Page {
    /// The selected text as plain text laid out by blocks, or the focused control's selection.
    /// P0 stub: empty.
    pub fn selection_text(&self) -> String {
        let _ = &self.interact.selection;
        String::new()
    }

    /// Select everything (or everything in the focused control). P0 stub.
    pub fn select_all(&mut self) {}
}
