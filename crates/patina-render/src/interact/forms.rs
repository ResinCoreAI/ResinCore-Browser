//! Form controls and submission (design §9).

use crate::page::Page;

/// Control values and form owners.
#[derive(Debug, Default)]
pub(crate) struct FormsState {}

impl Page {
    /// Encoded form state for the session journal; never contains password fields.
    /// P0 stub: empty.
    pub fn form_state(&self) -> Vec<u8> {
        let _ = &self.interact.forms;
        Vec::new()
    }

    /// Restore form state saved by [`Page::form_state`]. Unknown or malformed data is ignored.
    pub fn restore_form_state(&mut self, data: &[u8]) {
        let _ = data;
    }
}
