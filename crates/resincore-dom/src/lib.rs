//! Arena DOM for the ResinCore browser (phase-1 design §7).
//!
//! - Nodes live in a generational arena ([`NodeId`] = `Id<Node>`); a destroyed node's id is
//!   rejected by every method, even after its slot is reused.
//! - Element, text, doctype and rare data live in side tables owned by the [`Document`].
//! - Reading goes through [`NodeRef`]; every write goes through one private
//!   `store::commit(Op)` that validates, applies, bumps [`Document::version`] and notifies the
//!   [`MutationObserver`].
//! - Nothing recurses over tree depth: traversal, destruction and serialization are loops.
//! - [`debug::write_html5lib_tree`] prints the html5lib-tests `#document` format.

mod node_ref;
mod observer;
mod store;

pub mod debug;

use resincore_common::{Atom, AtomTable};

pub use node_ref::{AttrRef, Attrs, Children, Descendants, DoctypeRef, NodeRef};
pub use observer::{MutationObserver, MutationRecord};
pub use store::Node;

use store::{Op, Outcome, Store};

/// Handle of a node: arena index plus generation (8 bytes; `Option<NodeId>` is 8 bytes too).
pub type NodeId = resincore_common::arena::Id<Node>;

/// Kind of a DOM node.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u8)]
pub enum NodeKind {
    /// The document itself ([`Document::root`]).
    Document,
    /// `<!DOCTYPE …>`.
    DocumentType,
    /// A document fragment (used for template contents).
    DocumentFragment,
    /// An element.
    Element,
    /// A text node.
    Text,
    /// A comment.
    Comment,
}

/// Namespace of an element or attribute.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u8)]
pub enum Namespace {
    /// `http://www.w3.org/1999/xhtml`
    Html,
    /// `http://www.w3.org/2000/svg`
    Svg,
    /// `http://www.w3.org/1998/Math/MathML`
    MathMl,
    /// `http://www.w3.org/1999/xlink`
    XLink,
    /// `http://www.w3.org/XML/1998/namespace`
    Xml,
    /// `http://www.w3.org/2000/xmlns/`
    XmlNs,
    /// No namespace (ordinary attributes).
    None,
}

impl Namespace {
    /// The namespace URL (`""` for [`Namespace::None`]).
    pub const fn url(self) -> &'static str {
        match self {
            Namespace::Html => "http://www.w3.org/1999/xhtml",
            Namespace::Svg => "http://www.w3.org/2000/svg",
            Namespace::MathMl => "http://www.w3.org/1998/Math/MathML",
            Namespace::XLink => "http://www.w3.org/1999/xlink",
            Namespace::Xml => "http://www.w3.org/XML/1998/namespace",
            Namespace::XmlNs => "http://www.w3.org/2000/xmlns/",
            Namespace::None => "",
        }
    }
}

/// Document quirks mode (HTML Standard "quirks mode").
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
#[repr(u8)]
pub enum QuirksMode {
    /// Standards mode.
    #[default]
    NoQuirks,
    /// Limited-quirks (almost standards) mode.
    LimitedQuirks,
    /// Quirks mode.
    Quirks,
}

/// Why a DOM operation was refused. A refused operation changes nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DomError {
    /// An id is dead (destroyed) or does not belong to this document.
    StaleNode,
    /// A node or atom has the wrong kind for the operation (e.g. a child under a Text node, an
    /// attribute on a non-element, or a dynamic atom this document's table did not issue).
    WrongKind,
    /// The operation would break the tree: a cycle, a child that already has a parent, a
    /// reference node that is not a child of the parent, or a node that cannot be a child.
    HierarchyRequest,
    /// A [`DomLimits`] limit (or an internal `u32` range) would be exceeded.
    LimitExceeded,
}

impl core::fmt::Display for DomError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            DomError::StaleNode => "stale node id",
            DomError::WrongKind => "wrong node kind",
            DomError::HierarchyRequest => "hierarchy request error",
            DomError::LimitExceeded => "DOM limit exceeded",
        })
    }
}

impl std::error::Error for DomError {}

/// Limits of one document (phase-1 design §8.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DomLimits {
    /// Live nodes, the Document node included. Default 4,000,000.
    pub max_nodes: u32,
    /// Attributes per element. Default 65,535.
    pub max_attrs_per_element: u16,
    /// Bytes of text, comment and doctype strings, waste included until
    /// [`Document::compact`]. Default 256 MiB.
    pub max_text_bytes: u32,
    /// Bytes of attribute values, waste included until [`Document::compact`]. Default 256 MiB.
    pub max_attr_value_bytes: u32,
    /// Dynamic atoms. Default 1,000,000.
    pub max_atoms: u32,
    /// Bytes per dynamic atom. Default 65,536.
    pub max_atom_bytes: u32,
    /// Longest ancestor chain the cycle check walks; inserting a node that has children
    /// under a deeper node fails with [`DomError::LimitExceeded`]. Default 100,000.
    pub max_depth: u32,
}

impl Default for DomLimits {
    fn default() -> Self {
        Self {
            max_nodes: 4_000_000,
            max_attrs_per_element: u16::MAX,
            max_text_bytes: 256 << 20,
            max_attr_value_bytes: 256 << 20,
            max_atoms: resincore_common::atom::DEFAULT_MAX_ATOMS,
            max_atom_bytes: resincore_common::atom::DEFAULT_MAX_ATOM_BYTES,
            max_depth: 100_000,
        }
    }
}

/// Heap bytes reserved by a document, per table (capacity, not length).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryUsage {
    /// Node arena.
    pub nodes: usize,
    /// Element records (and their free list).
    pub element_data: usize,
    /// Attribute pool.
    pub attrs: usize,
    /// Attribute value bytes.
    pub attr_values: usize,
    /// Text/comment records (and their free list).
    pub text_records: usize,
    /// Text, comment and doctype string bytes.
    pub text_bytes: usize,
    /// Doctype records (and their free list).
    pub doctypes: usize,
    /// Rare-data records (and their free list).
    pub rare: usize,
    /// Dynamic atom table.
    pub atoms: usize,
}

impl MemoryUsage {
    /// Every field except `text_bytes`: the structural cost used for "bytes per node"
    /// (phase-1 design §12.2).
    pub fn structural(&self) -> usize {
        self.nodes
            + self.element_data
            + self.attrs
            + self.attr_values
            + self.text_records
            + self.doctypes
            + self.rare
            + self.atoms
    }

    /// All fields.
    pub fn total(&self) -> usize {
        self.structural() + self.text_bytes
    }
}

/// A DOM document: the node arena, its side tables and its atom table (ADR 0014).
pub struct Document {
    store: Store,
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

impl core::fmt::Debug for Document {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Document")
            .field("nodes", &self.node_count())
            .field("version", &self.version())
            .finish_non_exhaustive()
    }
}

fn expect_node(outcome: Outcome) -> Result<NodeId, DomError> {
    match outcome {
        Outcome::Node(id) => Ok(id),
        _ => Err(DomError::WrongKind),
    }
}

fn expect_done(outcome: Outcome) -> Result<(), DomError> {
    match outcome {
        Outcome::Done => Ok(()),
        _ => Err(DomError::WrongKind),
    }
}

impl Document {
    /// An empty document (just the Document node) with default limits.
    pub fn new() -> Self {
        Self::with_limits(DomLimits::default())
    }

    /// An empty document with `limits`. The Document node always exists, even with
    /// `max_nodes == 0`.
    pub fn with_limits(limits: DomLimits) -> Self {
        Self {
            store: Store::new(limits),
        }
    }

    // ------------------------------------------------------------ reading

    /// The Document node.
    pub fn root(&self) -> NodeId {
        self.store.root()
    }

    /// A reader for `id`; `None` if the id is dead or not from this document.
    pub fn get(&self, id: NodeId) -> Option<NodeRef<'_>> {
        self.store.get(id).map(|_| NodeRef::new(self, id.index()))
    }

    /// `true` if `id` names a live node of this document.
    pub fn is_alive(&self, id: NodeId) -> bool {
        self.store.get(id).is_some()
    }

    /// The document's quirks mode.
    pub fn quirks_mode(&self) -> QuirksMode {
        self.store.quirks()
    }

    /// The document's atom table (static atoms plus this document's dynamic atoms).
    pub fn atoms(&self) -> &AtomTable {
        self.store.atoms()
    }

    /// Number of live nodes, the Document node included.
    pub fn node_count(&self) -> u32 {
        self.store.live()
    }

    /// The limits this document was created with.
    pub fn limits(&self) -> &DomLimits {
        self.store.limits()
    }

    /// Mutation counter: +1 for every successful call of a mutating method (`create_*`,
    /// tree and data changes, [`set_quirks_mode`](Self::set_quirks_mode)), even one that turns
    /// out to change nothing. [`intern`](Self::intern) and [`compact`](Self::compact) do not
    /// change it.
    pub fn version(&self) -> u64 {
        self.store.version()
    }

    /// Heap bytes reserved per table.
    pub fn memory_usage(&self) -> MemoryUsage {
        self.store.memory_usage()
    }

    /// The first element child of the Document node.
    pub fn document_element(&self) -> Option<NodeRef<'_>> {
        self.get(self.root())?
            .children()
            .find(|c| c.kind() == NodeKind::Element)
    }

    /// Check the structure (links agree both ways, no cycles, side-table records are not
    /// shared, ranges are in bounds). Returns a description of the first violation.
    #[cfg(any(test, feature = "invariants"))]
    pub fn check_invariants(&self) -> Result<(), String> {
        self.store.check_invariants()
    }

    pub(crate) fn store(&self) -> &Store {
        &self.store
    }

    // ------------------------------------------------------------ creating

    /// Create a detached element. `name` must be static or issued by this document.
    pub fn create_element(&mut self, ns: Namespace, name: Atom) -> Result<NodeId, DomError> {
        expect_node(self.store.commit(Op::CreateElement { ns, name })?)
    }

    /// Create a detached text node.
    pub fn create_text(&mut self, data: &str) -> Result<NodeId, DomError> {
        expect_node(self.store.commit(Op::CreateText { data })?)
    }

    /// Create a detached comment.
    pub fn create_comment(&mut self, data: &str) -> Result<NodeId, DomError> {
        expect_node(self.store.commit(Op::CreateComment { data })?)
    }

    /// Create a detached doctype. A missing public or system id is stored as `""`.
    pub fn create_doctype(
        &mut self,
        name: &str,
        public_id: &str,
        system_id: &str,
    ) -> Result<NodeId, DomError> {
        expect_node(self.store.commit(Op::CreateDoctype {
            name,
            public_id,
            system_id,
        })?)
    }

    /// Create a detached document fragment.
    pub fn create_fragment(&mut self) -> Result<NodeId, DomError> {
        expect_node(self.store.commit(Op::CreateFragment)?)
    }

    /// Intern `s` in this document's atom table (static atoms need no entry). Not a mutation:
    /// does not change [`version`](Self::version).
    pub fn intern(&mut self, s: &str) -> Result<Atom, DomError> {
        match self.store.commit(Op::Intern { s })? {
            Outcome::Atom(a) => Ok(a),
            _ => Err(DomError::WrongKind),
        }
    }

    // ------------------------------------------------------------ tree structure

    /// Append the detached `child` as the last child of `parent`.
    pub fn append_child(&mut self, parent: NodeId, child: NodeId) -> Result<(), DomError> {
        expect_done(self.store.commit(Op::AppendChild { parent, child })?)
    }

    /// Insert the detached `child` before `reference` (a child of `parent`), or at the end if
    /// `reference` is `None`.
    pub fn insert_before(
        &mut self,
        parent: NodeId,
        child: NodeId,
        reference: Option<NodeId>,
    ) -> Result<(), DomError> {
        expect_done(self.store.commit(Op::InsertBefore {
            parent,
            child,
            reference,
        })?)
    }

    /// Remove `node` from its parent; it stays alive (and can be inserted again). A node
    /// without a parent is left as is.
    pub fn detach(&mut self, node: NodeId) -> Result<(), DomError> {
        expect_done(self.store.commit(Op::Detach { node })?)
    }

    /// Move every child of `from` to the end of `to`, in order.
    pub fn reparent_children(&mut self, from: NodeId, to: NodeId) -> Result<(), DomError> {
        expect_done(self.store.commit(Op::ReparentChildren { from, to })?)
    }

    /// Detach `node` and destroy it with its whole subtree (template contents included). Every
    /// id in the subtree dies. The Document node cannot be destroyed.
    pub fn destroy(&mut self, node: NodeId) -> Result<(), DomError> {
        expect_done(self.store.commit(Op::Destroy { node })?)
    }

    // ------------------------------------------------------------ data

    /// Set (or replace) the attribute `(ns, name)` of element `el`.
    pub fn set_attribute(
        &mut self,
        el: NodeId,
        ns: Namespace,
        name: Atom,
        value: &str,
    ) -> Result<(), DomError> {
        expect_done(self.store.commit(Op::SetAttribute {
            element: el,
            ns,
            name,
            value,
        })?)
    }

    /// Set several attributes of element `el`, in order (the same result as one
    /// [`set_attribute`](Self::set_attribute) per entry, a later duplicate replacing an earlier
    /// one) in time linear in `attrs.len()`. Every id, atom and limit is checked first: a
    /// refused call changes nothing.
    pub fn set_attributes(
        &mut self,
        el: NodeId,
        attrs: &[(Namespace, Atom, &str)],
    ) -> Result<(), DomError> {
        expect_done(
            self.store
                .commit(Op::SetAttributes { element: el, attrs })?,
        )
    }

    /// Remove the attribute `(ns, name)` of element `el`; `Ok(false)` if it was not set.
    pub fn remove_attribute(
        &mut self,
        el: NodeId,
        ns: Namespace,
        name: Atom,
    ) -> Result<bool, DomError> {
        match self.store.commit(Op::RemoveAttribute {
            element: el,
            ns,
            name,
        })? {
            Outcome::Removed(r) => Ok(r),
            _ => Err(DomError::WrongKind),
        }
    }

    /// Append `data` to a Text or Comment node (in place when it is the most recently written
    /// string, which is the parser's common case).
    pub fn append_text(&mut self, text_node: NodeId, data: &str) -> Result<(), DomError> {
        expect_done(self.store.commit(Op::AppendText {
            node: text_node,
            data,
        })?)
    }

    /// Replace the data of a Text or Comment node.
    pub fn set_text(&mut self, node: NodeId, data: &str) -> Result<(), DomError> {
        expect_done(self.store.commit(Op::SetText { node, data })?)
    }

    /// Make `fragment` the template contents of the HTML `template` element. A fragment can be
    /// the contents of one template only; previous contents of `template` are released (they
    /// stay alive as a plain fragment).
    pub fn set_template_contents(
        &mut self,
        template: NodeId,
        fragment: NodeId,
    ) -> Result<(), DomError> {
        expect_done(
            self.store
                .commit(Op::SetTemplateContents { template, fragment })?,
        )
    }

    /// Set the document's quirks mode.
    pub fn set_quirks_mode(&mut self, mode: QuirksMode) {
        // Cannot fail: the op has no ids and no limits.
        let _ = self.store.commit(Op::SetQuirksMode { mode });
    }

    // ------------------------------------------------------------ hooks and maintenance

    /// Install (or remove) the observer called after every mutation.
    pub fn set_observer(&mut self, observer: Option<Box<dyn MutationObserver>>) {
        self.store.set_observer(observer);
    }

    /// Rebuild side tables without waste and release spare capacity. Ids do not change and
    /// [`version`](Self::version) does not change.
    pub fn compact(&mut self) {
        let _ = self.store.commit(Op::Compact);
    }
}

#[cfg(test)]
mod tests;
