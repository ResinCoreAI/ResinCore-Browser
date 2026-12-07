//! Editing commands and IME composition in the focused control (design §9).

use patina_ipc::types::EditCommand;

use crate::output::PageOutput;
use crate::page::Page;

impl Page {
    /// Apply an editing command. P0 stub.
    pub fn edit(&mut self, command: &EditCommand) -> Vec<PageOutput> {
        let _ = command;
        Vec::new()
    }

    /// Show IME preedit `text` with cursor byte range `cursor`. P0 stub.
    pub fn ime_set_composition(
        &mut self,
        text: &str,
        cursor: Option<(u32, u32)>,
    ) -> Vec<PageOutput> {
        let _ = (text, cursor);
        Vec::new()
    }

    /// Insert IME committed `text`. P0 stub.
    pub fn ime_commit(&mut self, text: &str) -> Vec<PageOutput> {
        let _ = text;
        Vec::new()
    }
}
