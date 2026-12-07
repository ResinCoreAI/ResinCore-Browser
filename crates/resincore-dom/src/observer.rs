//! The phase-1 mutation hook (phase-1 design §7.3). Phase 4 builds the web-facing
//! MutationObserver on top of it.

use resincore_common::Atom;

use crate::{Namespace, NodeId, QuirksMode};

/// What one mutation did. Records are delivered right after the change, with the new
/// document version; one mutating call may deliver several records with the same version
/// (e.g. `reparent_children` reports each moved child, `destroy` of an attached node reports
/// `Detached` then `Destroyed`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MutationRecord<'a> {
    /// A node was created (detached).
    Created {
        /// The new node.
        node: NodeId,
    },
    /// `node` was inserted under `parent` between `prev` and `next`.
    Inserted {
        /// New parent.
        parent: NodeId,
        /// Inserted node.
        node: NodeId,
        /// Previous sibling after the insertion.
        prev: Option<NodeId>,
        /// Next sibling after the insertion.
        next: Option<NodeId>,
    },
    /// `node` was removed from `parent`, where it sat between `prev` and `next`.
    Detached {
        /// Former parent.
        parent: NodeId,
        /// Removed node.
        node: NodeId,
        /// Former previous sibling.
        prev: Option<NodeId>,
        /// Former next sibling.
        next: Option<NodeId>,
    },
    /// `node` and its whole subtree (template contents included) were destroyed.
    Destroyed {
        /// Root of the destroyed subtree (its id is already dead).
        node: NodeId,
    },
    /// An attribute was added (`old == None`), changed, or removed (`new == None`).
    AttributeChanged {
        /// The element.
        element: NodeId,
        /// Attribute namespace.
        ns: Namespace,
        /// Attribute local name.
        name: Atom,
        /// Previous value.
        old: Option<&'a str>,
        /// New value.
        new: Option<&'a str>,
    },
    /// Text or comment data changed. `appended_from = Some(n)`: bytes from `n` on were
    /// appended; `None`: the data was replaced.
    CharacterData {
        /// The Text or Comment node.
        node: NodeId,
        /// Old length in bytes when data was appended.
        appended_from: Option<u32>,
    },
    /// `fragment` became the template contents of `template`.
    TemplateContentsSet {
        /// The template element.
        template: NodeId,
        /// Its contents fragment.
        fragment: NodeId,
    },
    /// The document's quirks mode was set.
    QuirksModeChanged {
        /// The new mode.
        mode: QuirksMode,
    },
}

/// Receives every mutation of a document. It gets no access to the document, so it cannot
/// re-enter it; copy what you need out of the record.
pub trait MutationObserver: Send {
    /// Called after a mutation, with the document's new version.
    fn on_mutation(&mut self, version: u64, record: &MutationRecord<'_>);
}
