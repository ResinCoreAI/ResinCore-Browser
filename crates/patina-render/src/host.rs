//! The renderer side of the browser ↔ renderer contract (phase-3 design §4, WP-BR): turns
//! `ToRenderer` messages into `Page` calls and `PageOutput` into `FromRenderer`, owns the root
//! scroll offset, lifecycle and tile drawing.
//!
//! P0 status: state only.

use patina_ipc::types::Lifecycle;

use crate::page::Page;

/// Host-owned state of a page.
#[derive(Debug, Default)]
pub struct HostState {
    lifecycle: Option<Lifecycle>,
}

impl Page {
    /// Change the page's lifecycle state (design §16). P0 stub: records it.
    pub fn set_lifecycle(&mut self, lifecycle: Lifecycle) {
        self.host.lifecycle = Some(lifecycle);
    }
}
