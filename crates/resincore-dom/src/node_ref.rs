//! Read-only views: [`NodeRef`] and its iterators (phase-1 design §7.2).

use resincore_common::Atom;

use crate::store::{Attr, NONE, Node};
use crate::{Document, Namespace, NodeId, NodeKind};

/// A live node of a borrowed [`Document`]. The id was checked when the `NodeRef` was made and
/// the document cannot change while it is borrowed, so accessors never fail.
#[derive(Clone, Copy)]
pub struct NodeRef<'a> {
    doc: &'a Document,
    index: u32,
}

impl PartialEq for NodeRef<'_> {
    fn eq(&self, other: &Self) -> bool {
        core::ptr::eq(self.doc, other.doc) && self.index == other.index
    }
}

impl Eq for NodeRef<'_> {}

impl core::fmt::Debug for NodeRef<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("NodeRef")
            .field("id", &self.id())
            .field("kind", &self.kind())
            .field("name", &self.local_name())
            .finish()
    }
}

impl<'a> NodeRef<'a> {
    pub(crate) fn new(doc: &'a Document, index: u32) -> Self {
        Self { doc, index }
    }

    fn node(self) -> &'a Node {
        self.doc.store().node(self.index)
    }

    fn at(self, index: u32) -> Option<NodeRef<'a>> {
        if index == NONE {
            return None;
        }
        self.doc
            .store()
            .node_opt(index)
            .map(|_| NodeRef::new(self.doc, index))
    }

    /// The node's id.
    pub fn id(self) -> NodeId {
        NodeId::from_raw_parts(self.index, self.node().gen_raw())
    }

    /// The document this node belongs to.
    pub fn document(self) -> &'a Document {
        self.doc
    }

    /// Node kind.
    pub fn kind(self) -> NodeKind {
        self.node().kind().unwrap_or(NodeKind::Comment)
    }

    /// Parent node (template contents fragments have none).
    pub fn parent(self) -> Option<NodeRef<'a>> {
        self.at(self.node().parent())
    }

    /// First child.
    pub fn first_child(self) -> Option<NodeRef<'a>> {
        self.at(self.node().first_child())
    }

    /// Last child.
    pub fn last_child(self) -> Option<NodeRef<'a>> {
        self.at(self.node().last_child())
    }

    /// Previous sibling.
    pub fn prev_sibling(self) -> Option<NodeRef<'a>> {
        self.at(self.node().prev_sibling())
    }

    /// Next sibling.
    pub fn next_sibling(self) -> Option<NodeRef<'a>> {
        self.at(self.node().next_sibling())
    }

    /// Children in order.
    pub fn children(self) -> Children<'a> {
        Children {
            next: self.first_child(),
        }
    }

    /// Descendants in tree order (preorder), excluding `self` and template contents. Uses
    /// sibling/parent links, no recursion and no allocation.
    pub fn descendants(self) -> Descendants<'a> {
        Descendants {
            root: self,
            next: self.first_child(),
        }
    }

    /// Element local name (`Atom::EMPTY` for other kinds).
    pub fn name(self) -> Atom {
        self.node().name()
    }

    /// Element namespace ([`Namespace::None`] for other kinds).
    pub fn namespace(self) -> Namespace {
        self.node().ns()
    }

    /// Element local name as a string (`""` for other kinds).
    pub fn local_name(self) -> &'a str {
        self.doc.atoms().resolve(self.node().name())
    }

    /// `true` for an element in the HTML namespace named `name`.
    pub fn is_html(self, name: Atom) -> bool {
        self.kind() == NodeKind::Element
            && self.node().ns() == Namespace::Html
            && self.node().name() == name
    }

    /// `true` for an element.
    pub fn is_element(self) -> bool {
        self.kind() == NodeKind::Element
    }

    /// Attributes in insertion order (empty for non-elements).
    pub fn attrs(self) -> Attrs<'a> {
        Attrs {
            doc: self.doc,
            inner: self.doc.store().element_attrs(self.node()).iter(),
        }
    }

    /// Value of the no-namespace attribute `name`.
    pub fn attr(self, name: Atom) -> Option<&'a str> {
        self.attr_ns(Namespace::None, name)
    }

    /// Value of the attribute `(ns, name)`.
    pub fn attr_ns(self, ns: Namespace, name: Atom) -> Option<&'a str> {
        self.attrs()
            .find(|a| a.ns == ns && a.name == name)
            .map(|a| a.value)
    }

    /// Data of a Text or Comment node.
    pub fn text(self) -> Option<&'a str> {
        self.doc.store().text_of(self.node())
    }

    /// Doctype fields of a DocumentType node.
    pub fn doctype(self) -> Option<DoctypeRef<'a>> {
        let (name, public_id, system_id) = self.doc.store().doctype_of(self.node())?;
        Some(DoctypeRef {
            name,
            public_id,
            system_id,
        })
    }

    /// The template contents fragment of a `template` element.
    pub fn template_contents(self) -> Option<NodeRef<'a>> {
        let i = self.doc.store().template_contents_of(self.node())?;
        self.at(i)
    }

    /// For a template contents fragment, its template element.
    pub fn template_host(self) -> Option<NodeRef<'a>> {
        self.at(self.node().template_host()?)
    }
}

/// Iterator over the children of a node.
#[derive(Clone)]
pub struct Children<'a> {
    next: Option<NodeRef<'a>>,
}

impl<'a> Iterator for Children<'a> {
    type Item = NodeRef<'a>;

    fn next(&mut self) -> Option<NodeRef<'a>> {
        let cur = self.next?;
        self.next = cur.next_sibling();
        Some(cur)
    }
}

/// Preorder iterator over the descendants of a node.
#[derive(Clone)]
pub struct Descendants<'a> {
    root: NodeRef<'a>,
    next: Option<NodeRef<'a>>,
}

impl<'a> Iterator for Descendants<'a> {
    type Item = NodeRef<'a>;

    fn next(&mut self) -> Option<NodeRef<'a>> {
        let cur = self.next?;
        self.next = match cur.first_child() {
            Some(c) => Some(c),
            None => {
                let mut n = cur;
                loop {
                    if n == self.root {
                        break None;
                    }
                    if let Some(s) = n.next_sibling() {
                        break Some(s);
                    }
                    match n.parent() {
                        Some(p) if p != self.root => n = p,
                        _ => break None,
                    }
                }
            }
        };
        Some(cur)
    }
}

/// One attribute of an element.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttrRef<'a> {
    /// Namespace ([`Namespace::None`] for ordinary attributes).
    pub ns: Namespace,
    /// Local name.
    pub name: Atom,
    /// Local name as a string.
    pub name_str: &'a str,
    /// Value.
    pub value: &'a str,
}

/// Iterator over the attributes of an element.
#[derive(Clone)]
pub struct Attrs<'a> {
    doc: &'a Document,
    inner: core::slice::Iter<'a, Attr>,
}

impl<'a> Iterator for Attrs<'a> {
    type Item = AttrRef<'a>;

    fn next(&mut self) -> Option<AttrRef<'a>> {
        let a = self.inner.next()?;
        Some(AttrRef {
            ns: a.ns(),
            name: a.name(),
            name_str: self.doc.atoms().resolve(a.name()),
            value: self.doc.store().attr_value(a.value()),
        })
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl ExactSizeIterator for Attrs<'_> {}

/// The fields of a DocumentType node. Missing ids are `""`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DoctypeRef<'a> {
    /// Doctype name.
    pub name: &'a str,
    /// Public identifier.
    pub public_id: &'a str,
    /// System identifier.
    pub system_id: &'a str,
}
