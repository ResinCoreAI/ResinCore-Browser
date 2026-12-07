//! Find in page (design §8).

use patina_ipc::renderer::FindOptions;

use crate::output::PageOutput;
use crate::page::Page;

/// Matches of the current search.
#[derive(Debug, Default)]
pub(crate) struct FindState {}

impl Page {
    /// Find `text` (empty clears). P0 stub: no matches.
    pub fn find(&mut self, text: &str, options: FindOptions) -> Vec<PageOutput> {
        let _ = (text, options, &self.interact.find);
        vec![PageOutput::FindResult {
            matches: 0,
            current: 0,
        }]
    }
}
