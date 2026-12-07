//! Interaction (phase-3 design §8–§9, WP-IX): hit testing, focus and pseudo-class state,
//! selection, copy, find, forms and editing, IME.
//!
//! Each submodule adds its own `impl Page` block. P0 status: signatures fixed, bodies are
//! stubs that do nothing.

mod edit;
mod find;
mod forms;
mod hit;
mod input;
mod selection;

/// All interaction state of one page.
#[derive(Debug, Default)]
pub struct InteractState {
    pub(crate) selection: selection::SelectionState,
    pub(crate) find: find::FindState,
    pub(crate) forms: forms::FormsState,
}
