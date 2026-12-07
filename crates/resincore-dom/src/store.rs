//! The only module that writes DOM links and side tables (phase-1 design §7.3).
//!
//! Every write goes through [`Store::commit`] with an [`Op`]. `commit` is the single place that
//! validates ids, kinds and limits, applies the change, bumps the document version and calls
//! the mutation observer. Fields of [`Node`] and of every side table are private to this module;
//! the rest of the crate reads them through `pub(crate)` getters.

use core::num::NonZeroU32;

use resincore_common::arena::{NO_INDEX, Slot, SlotArena};
use resincore_common::{Atom, AtomTable, StrBuf, StrRange, atoms};

use crate::{
    DomError, DomLimits, MemoryUsage, MutationObserver, MutationRecord, Namespace, NodeId,
    NodeKind, QuirksMode,
};

/// "No node" in a link field.
pub(crate) const NONE: u32 = NO_INDEX;

/// Fragment flag: this fragment is the contents of the template whose index is in `data`.
const FLAG_TEMPLATE_CONTENTS: u16 = 1;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
enum RawKind {
    Document,
    DocumentType,
    DocumentFragment,
    Element,
    Text,
    Comment,
    /// Vacant arena slot; `parent` is the free-list link.
    Free,
}

impl RawKind {
    const fn public(self) -> Option<NodeKind> {
        match self {
            RawKind::Document => Some(NodeKind::Document),
            RawKind::DocumentType => Some(NodeKind::DocumentType),
            RawKind::DocumentFragment => Some(NodeKind::DocumentFragment),
            RawKind::Element => Some(NodeKind::Element),
            RawKind::Text => Some(NodeKind::Text),
            RawKind::Comment => Some(NodeKind::Comment),
            RawKind::Free => None,
        }
    }

    const fn can_have_children(self) -> bool {
        matches!(
            self,
            RawKind::Document | RawKind::DocumentFragment | RawKind::Element
        )
    }
}

/// One DOM node in the arena: 36 bytes (phase-1 design §7.1). All fields are private; links
/// are arena indices with `u32::MAX` meaning "none".
#[derive(Clone, Debug)]
pub struct Node {
    parent: u32,
    first_child: u32,
    last_child: u32,
    prev_sibling: u32,
    next_sibling: u32,
    kind: RawKind,
    ns: Namespace,
    flags: u16,
    /// Local name of an element; `Atom::EMPTY` for other kinds.
    name: Atom,
    /// Index into the side table for this kind (elements, texts, doctypes); for a template
    /// contents fragment, the host template's index.
    data: u32,
    generation: NonZeroU32,
}

const _: () = assert!(core::mem::size_of::<Node>() <= 48); // M1.3 criterion

/// Returned by readers when an internal index does not resolve (never expected; avoids panics).
static DUMMY: Node = Node::blank(RawKind::Free, NonZeroU32::MIN);

impl Node {
    const fn blank(kind: RawKind, generation: NonZeroU32) -> Node {
        Node {
            parent: NONE,
            first_child: NONE,
            last_child: NONE,
            prev_sibling: NONE,
            next_sibling: NONE,
            kind,
            ns: Namespace::None,
            flags: 0,
            name: Atom::EMPTY,
            data: NONE,
            generation,
        }
    }

    pub(crate) fn kind(&self) -> Option<NodeKind> {
        self.kind.public()
    }
    pub(crate) fn parent(&self) -> u32 {
        self.parent
    }
    pub(crate) fn first_child(&self) -> u32 {
        self.first_child
    }
    pub(crate) fn last_child(&self) -> u32 {
        self.last_child
    }
    pub(crate) fn prev_sibling(&self) -> u32 {
        self.prev_sibling
    }
    pub(crate) fn next_sibling(&self) -> u32 {
        self.next_sibling
    }
    pub(crate) fn ns(&self) -> Namespace {
        self.ns
    }
    pub(crate) fn name(&self) -> Atom {
        self.name
    }
    pub(crate) fn gen_raw(&self) -> NonZeroU32 {
        self.generation
    }
    /// Host template index if this is a template contents fragment.
    pub(crate) fn template_host(&self) -> Option<u32> {
        (self.kind == RawKind::DocumentFragment && self.flags & FLAG_TEMPLATE_CONTENTS != 0)
            .then_some(self.data)
    }
}

impl Slot for Node {
    fn generation(&self) -> NonZeroU32 {
        self.generation
    }
    fn is_vacant(&self) -> bool {
        self.kind == RawKind::Free
    }
    fn next_free(&self) -> u32 {
        self.parent
    }
    fn vacate(&mut self, next_free: u32, generation: NonZeroU32) {
        *self = Node::blank(RawKind::Free, generation);
        self.parent = next_free;
    }
}

/// Element side-table record: 12 bytes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ElementData {
    attrs_start: u32,
    attrs_len: u16,
    attrs_cap: u16,
    rare: u32,
}

/// Attribute record in the document-wide pool: 16 bytes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Attr {
    name: Atom,
    ns: Namespace,
    value: StrRange,
}

impl Attr {
    const BLANK: Attr = Attr {
        name: Atom::EMPTY,
        ns: Namespace::None,
        value: StrRange { start: 0, len: 0 },
    };
    pub(crate) fn name(&self) -> Atom {
        self.name
    }
    pub(crate) fn ns(&self) -> Namespace {
        self.ns
    }
    pub(crate) fn value(&self) -> StrRange {
        self.value
    }
}

/// Doctype side-table record: 24 bytes (strings live in the text buffer).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct DoctypeData {
    name: StrRange,
    public_id: StrRange,
    system_id: StrRange,
}

/// Rarely used per-element data; only elements that need it pay for it.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct RareData {
    template_contents: Option<NodeId>,
}

/// Every write the DOM supports. One variant per public mutating method of `Document`; the
/// mapping in [`Op::observable`] (and the tests built on it) is an exhaustive `match`, so a new
/// variant cannot be added without deciding whether it bumps the version.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Op<'a> {
    CreateElement {
        ns: Namespace,
        name: Atom,
    },
    CreateText {
        data: &'a str,
    },
    CreateComment {
        data: &'a str,
    },
    CreateDoctype {
        name: &'a str,
        public_id: &'a str,
        system_id: &'a str,
    },
    CreateFragment,
    AppendChild {
        parent: NodeId,
        child: NodeId,
    },
    InsertBefore {
        parent: NodeId,
        child: NodeId,
        reference: Option<NodeId>,
    },
    Detach {
        node: NodeId,
    },
    ReparentChildren {
        from: NodeId,
        to: NodeId,
    },
    Destroy {
        node: NodeId,
    },
    SetAttribute {
        element: NodeId,
        ns: Namespace,
        name: Atom,
        value: &'a str,
    },
    RemoveAttribute {
        element: NodeId,
        ns: Namespace,
        name: Atom,
    },
    SetAttributes {
        element: NodeId,
        attrs: &'a [(Namespace, Atom, &'a str)],
    },
    AppendText {
        node: NodeId,
        data: &'a str,
    },
    SetText {
        node: NodeId,
        data: &'a str,
    },
    SetTemplateContents {
        template: NodeId,
        fragment: NodeId,
    },
    SetQuirksMode {
        mode: QuirksMode,
    },
    Intern {
        s: &'a str,
    },
    Compact,
}

impl Op<'_> {
    /// `true` if a successful commit of this op bumps the version (and may notify the
    /// observer). Interning and compaction change no node and nothing a reader can observe.
    pub(crate) const fn observable(&self) -> bool {
        match self {
            Op::CreateElement { .. }
            | Op::CreateText { .. }
            | Op::CreateComment { .. }
            | Op::CreateDoctype { .. }
            | Op::CreateFragment
            | Op::AppendChild { .. }
            | Op::InsertBefore { .. }
            | Op::Detach { .. }
            | Op::ReparentChildren { .. }
            | Op::Destroy { .. }
            | Op::SetAttribute { .. }
            | Op::RemoveAttribute { .. }
            | Op::SetAttributes { .. }
            | Op::AppendText { .. }
            | Op::SetText { .. }
            | Op::SetTemplateContents { .. }
            | Op::SetQuirksMode { .. } => true,
            Op::Intern { .. } | Op::Compact => false,
        }
    }
}

/// Result of a successful commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Done,
    Node(NodeId),
    Atom(Atom),
    Removed(bool),
}

type Observer = Option<Box<dyn MutationObserver>>;

fn emit(observer: &mut Observer, version: u64, record: &MutationRecord<'_>) {
    if let Some(o) = observer.as_mut() {
        o.on_mutation(version, record);
    }
}

/// All DOM state. Owned by `Document`.
pub(crate) struct Store {
    nodes: SlotArena<Node>,
    root: NodeId,
    elements: Vec<ElementData>,
    free_elements: Vec<u32>,
    attrs: Vec<Attr>,
    /// Attribute pool slots no longer referenced (relocated or destroyed ranges).
    attrs_wasted: u32,
    attr_values: StrBuf,
    texts: Vec<StrRange>,
    free_texts: Vec<u32>,
    text: StrBuf,
    doctypes: Vec<DoctypeData>,
    free_doctypes: Vec<u32>,
    rare: Vec<RareData>,
    free_rare: Vec<u32>,
    atoms: AtomTable,
    quirks: QuirksMode,
    version: u64,
    limits: DomLimits,
    observer: Observer,
    /// Write target for links that do not resolve (never expected); keeps writers panic-free.
    scratch: Node,
}

impl Store {
    pub(crate) fn new(limits: DomLimits) -> Store {
        let mut nodes = SlotArena::new();
        let root = nodes
            .insert_with(|g| Node::blank(RawKind::Document, g))
            .unwrap_or(resincore_common::Id::from_raw_parts(0, NonZeroU32::MIN));
        Store {
            nodes,
            root,
            elements: Vec::new(),
            free_elements: Vec::new(),
            attrs: Vec::new(),
            attrs_wasted: 0,
            attr_values: StrBuf::with_max_bytes(limits.max_attr_value_bytes),
            texts: Vec::new(),
            free_texts: Vec::new(),
            text: StrBuf::with_max_bytes(limits.max_text_bytes),
            doctypes: Vec::new(),
            free_doctypes: Vec::new(),
            rare: Vec::new(),
            free_rare: Vec::new(),
            atoms: AtomTable::with_limits(limits.max_atoms, limits.max_atom_bytes),
            quirks: QuirksMode::NoQuirks,
            version: 0,
            limits,
            observer: None,
            scratch: Node::blank(RawKind::Free, NonZeroU32::MIN),
        }
    }

    // ---------------------------------------------------------------- reads

    pub(crate) fn root(&self) -> NodeId {
        self.root
    }
    pub(crate) fn version(&self) -> u64 {
        self.version
    }
    pub(crate) fn quirks(&self) -> QuirksMode {
        self.quirks
    }
    pub(crate) fn atoms(&self) -> &AtomTable {
        &self.atoms
    }
    pub(crate) fn live(&self) -> u32 {
        self.nodes.live()
    }
    pub(crate) fn limits(&self) -> &DomLimits {
        &self.limits
    }
    pub(crate) fn get(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(id)
    }
    /// The live node at `index`, or a vacant dummy (callers only pass valid links).
    pub(crate) fn node(&self, index: u32) -> &Node {
        self.nodes.get_by_index(index).unwrap_or(&DUMMY)
    }
    pub(crate) fn node_opt(&self, index: u32) -> Option<&Node> {
        self.nodes.get_by_index(index)
    }
    pub(crate) fn id_of(&self, index: u32) -> Option<NodeId> {
        self.nodes.id_of_index(index)
    }
    pub(crate) fn element_attrs(&self, node: &Node) -> &[Attr] {
        if node.kind != RawKind::Element {
            return &[];
        }
        let Some(e) = self.elements.get(node.data as usize) else {
            return &[];
        };
        let start = e.attrs_start as usize;
        self.attrs
            .get(start..start + usize::from(e.attrs_len))
            .unwrap_or(&[])
    }
    pub(crate) fn attr_value(&self, r: StrRange) -> &str {
        self.attr_values.get(r)
    }
    pub(crate) fn text_of(&self, node: &Node) -> Option<&str> {
        match node.kind {
            RawKind::Text | RawKind::Comment => self
                .texts
                .get(node.data as usize)
                .map(|r| self.text.get(*r)),
            _ => None,
        }
    }
    pub(crate) fn doctype_of(&self, node: &Node) -> Option<(&str, &str, &str)> {
        if node.kind != RawKind::DocumentType {
            return None;
        }
        let d = self.doctypes.get(node.data as usize)?;
        Some((
            self.text.get(d.name),
            self.text.get(d.public_id),
            self.text.get(d.system_id),
        ))
    }
    /// Index of the template contents fragment of the element `node`, if any.
    pub(crate) fn template_contents_of(&self, node: &Node) -> Option<u32> {
        if node.kind != RawKind::Element {
            return None;
        }
        let e = self.elements.get(node.data as usize)?;
        let id = self.rare.get(e.rare as usize)?.template_contents?;
        self.nodes.get(id).map(|_| id.index())
    }
    /// Parent, or the host template for a template contents fragment.
    pub(crate) fn virtual_parent(&self, index: u32) -> u32 {
        let n = self.node(index);
        if n.parent != NONE {
            n.parent
        } else {
            n.template_host().unwrap_or(NONE)
        }
    }

    pub(crate) fn memory_usage(&self) -> MemoryUsage {
        use core::mem::size_of;
        let u32s = |v: &Vec<u32>| v.capacity() * size_of::<u32>();
        MemoryUsage {
            nodes: self.nodes.heap_bytes(),
            element_data: self.elements.capacity() * size_of::<ElementData>()
                + u32s(&self.free_elements),
            attrs: self.attrs.capacity() * size_of::<Attr>(),
            attr_values: self.attr_values.heap_bytes(),
            text_records: self.texts.capacity() * size_of::<StrRange>() + u32s(&self.free_texts),
            text_bytes: self.text.heap_bytes(),
            doctypes: self.doctypes.capacity() * size_of::<DoctypeData>()
                + u32s(&self.free_doctypes),
            rare: self.rare.capacity() * size_of::<RareData>() + u32s(&self.free_rare),
            atoms: self.atoms.heap_bytes(),
        }
    }

    pub(crate) fn set_observer(&mut self, observer: Observer) {
        self.observer = observer;
    }

    // ---------------------------------------------------------------- the write path

    /// Validate and apply `op`. On error nothing has changed.
    pub(crate) fn commit(&mut self, op: Op<'_>) -> Result<Outcome, DomError> {
        let version = self.version.wrapping_add(1);
        // The observer is taken out for the duration of the op so records can borrow the
        // document's buffers while it runs; it gets no access to the document itself.
        let mut observer = self.observer.take();
        let result = self.apply(op, version, &mut observer);
        self.observer = observer;
        if result.is_ok() && op.observable() {
            self.version = version;
        }
        result
    }

    fn apply(&mut self, op: Op<'_>, v: u64, obs: &mut Observer) -> Result<Outcome, DomError> {
        match op {
            Op::CreateElement { ns, name } => {
                self.check_node_room()?;
                if !self.atoms.contains(name) {
                    return Err(DomError::WrongKind);
                }
                if self.free_elements.is_empty() && self.elements.len() >= NONE as usize {
                    return Err(DomError::LimitExceeded);
                }
                let record = ElementData {
                    attrs_start: self.attrs.len().min(NONE as usize) as u32,
                    attrs_len: 0,
                    attrs_cap: 0,
                    rare: NONE,
                };
                let data = take_slot(&mut self.elements, &mut self.free_elements, record);
                let id = self.new_node(RawKind::Element, ns, name, data)?;
                emit(obs, v, &MutationRecord::Created { node: id });
                Ok(Outcome::Node(id))
            }
            Op::CreateText { data } | Op::CreateComment { data } => {
                self.check_node_room()?;
                let kind = if matches!(op, Op::CreateText { .. }) {
                    RawKind::Text
                } else {
                    RawKind::Comment
                };
                if self.free_texts.is_empty() && self.texts.len() >= NONE as usize {
                    return Err(DomError::LimitExceeded);
                }
                let range = push_str(&mut self.text, data)?;
                let index = take_slot(&mut self.texts, &mut self.free_texts, range);
                let id = self.new_node(kind, Namespace::None, Atom::EMPTY, index)?;
                emit(obs, v, &MutationRecord::Created { node: id });
                Ok(Outcome::Node(id))
            }
            Op::CreateDoctype {
                name,
                public_id,
                system_id,
            } => {
                self.check_node_room()?;
                let total = name.len() as u64 + public_id.len() as u64 + system_id.len() as u64;
                if self.text.len() as u64 + total > u64::from(self.text.max_bytes())
                    || (self.free_doctypes.is_empty() && self.doctypes.len() >= NONE as usize)
                {
                    return Err(DomError::LimitExceeded);
                }
                let record = DoctypeData {
                    name: push_str(&mut self.text, name)?,
                    public_id: push_str(&mut self.text, public_id)?,
                    system_id: push_str(&mut self.text, system_id)?,
                };
                let index = take_slot(&mut self.doctypes, &mut self.free_doctypes, record);
                let id =
                    self.new_node(RawKind::DocumentType, Namespace::None, Atom::EMPTY, index)?;
                emit(obs, v, &MutationRecord::Created { node: id });
                Ok(Outcome::Node(id))
            }
            Op::CreateFragment => {
                self.check_node_room()?;
                let id = self.new_node(
                    RawKind::DocumentFragment,
                    Namespace::None,
                    Atom::EMPTY,
                    NONE,
                )?;
                emit(obs, v, &MutationRecord::Created { node: id });
                Ok(Outcome::Node(id))
            }
            Op::AppendChild { parent, child } => {
                self.insert(parent, child, None, v, obs)?;
                Ok(Outcome::Done)
            }
            Op::InsertBefore {
                parent,
                child,
                reference,
            } => {
                self.insert(parent, child, reference, v, obs)?;
                Ok(Outcome::Done)
            }
            Op::Detach { node } => {
                let i = self.live_index(node)?;
                let p = self.node(i).parent;
                if p != NONE {
                    let record = self.detached_record(i);
                    self.unlink(i);
                    emit(obs, v, &record);
                }
                Ok(Outcome::Done)
            }
            Op::ReparentChildren { from, to } => {
                self.reparent_children(from, to, v, obs)?;
                Ok(Outcome::Done)
            }
            Op::Destroy { node } => {
                self.destroy(node, v, obs)?;
                Ok(Outcome::Done)
            }
            Op::SetAttribute {
                element,
                ns,
                name,
                value,
            } => {
                self.set_attribute(element, ns, name, value, false, v, obs)?;
                Ok(Outcome::Done)
            }
            Op::SetAttributes { element, attrs } => {
                self.set_attributes(element, attrs, v, obs)?;
                Ok(Outcome::Done)
            }
            Op::RemoveAttribute { element, ns, name } => {
                let removed = self.remove_attribute(element, ns, name, v, obs)?;
                Ok(Outcome::Removed(removed))
            }
            Op::AppendText { node, data } => {
                let (i, d, old) = self.character_data(node)?;
                let new = self
                    .text
                    .extend_last(old, data)
                    .map_err(|_| DomError::LimitExceeded)?;
                if let Some(r) = self.texts.get_mut(d) {
                    *r = new;
                }
                let id = self.id_of(i).unwrap_or(node);
                let rec = MutationRecord::CharacterData {
                    node: id,
                    appended_from: Some(old.len),
                };
                emit(obs, v, &rec);
                Ok(Outcome::Done)
            }
            Op::SetText { node, data } => {
                let (i, d, old) = self.character_data(node)?;
                let new = push_str(&mut self.text, data)?;
                self.text.mark_wasted(old);
                if let Some(r) = self.texts.get_mut(d) {
                    *r = new;
                }
                let id = self.id_of(i).unwrap_or(node);
                let rec = MutationRecord::CharacterData {
                    node: id,
                    appended_from: None,
                };
                emit(obs, v, &rec);
                Ok(Outcome::Done)
            }
            Op::SetTemplateContents { template, fragment } => {
                self.set_template_contents(template, fragment, v, obs)?;
                Ok(Outcome::Done)
            }
            Op::SetQuirksMode { mode } => {
                self.quirks = mode;
                emit(obs, v, &MutationRecord::QuirksModeChanged { mode });
                Ok(Outcome::Done)
            }
            Op::Intern { s } => self
                .atoms
                .intern(s)
                .map(Outcome::Atom)
                .map_err(|_| DomError::LimitExceeded),
            Op::Compact => {
                self.compact();
                Ok(Outcome::Done)
            }
        }
    }

    // ---------------------------------------------------------------- helpers

    fn nm(&mut self, index: u32) -> &mut Node {
        match self.nodes.get_by_index_mut(index) {
            Some(n) => n,
            None => &mut self.scratch,
        }
    }

    fn live_index(&self, id: NodeId) -> Result<u32, DomError> {
        self.nodes
            .get(id)
            .map(|_| id.index())
            .ok_or(DomError::StaleNode)
    }

    fn check_node_room(&self) -> Result<(), DomError> {
        if self.nodes.live() >= self.limits.max_nodes {
            Err(DomError::LimitExceeded)
        } else {
            Ok(())
        }
    }

    fn new_node(
        &mut self,
        kind: RawKind,
        ns: Namespace,
        name: Atom,
        data: u32,
    ) -> Result<NodeId, DomError> {
        self.nodes
            .insert_with(|generation| Node {
                kind,
                ns,
                name,
                data,
                ..Node::blank(kind, generation)
            })
            .map_err(|_| DomError::LimitExceeded)
    }

    /// `(node index, text record index, current range)` of a Text or Comment node.
    fn character_data(&self, node: NodeId) -> Result<(u32, usize, StrRange), DomError> {
        let i = self.live_index(node)?;
        let n = self.node(i);
        if !matches!(n.kind, RawKind::Text | RawKind::Comment) {
            return Err(DomError::WrongKind);
        }
        let d = n.data as usize;
        let old = self.texts.get(d).copied().unwrap_or_default();
        Ok((i, d, old))
    }

    fn opt_id(&self, index: u32) -> Option<NodeId> {
        if index == NONE {
            None
        } else {
            self.id_of(index)
        }
    }

    fn detached_record(&self, i: u32) -> MutationRecord<'static> {
        let n = self.node(i);
        MutationRecord::Detached {
            parent: self.opt_id(n.parent).unwrap_or(self.root),
            node: self.id_of(i).unwrap_or(self.root),
            prev: self.opt_id(n.prev_sibling),
            next: self.opt_id(n.next_sibling),
        }
    }

    fn inserted_record(&self, i: u32) -> MutationRecord<'static> {
        let n = self.node(i);
        MutationRecord::Inserted {
            parent: self.opt_id(n.parent).unwrap_or(self.root),
            node: self.id_of(i).unwrap_or(self.root),
            prev: self.opt_id(n.prev_sibling),
            next: self.opt_id(n.next_sibling),
        }
    }

    /// Does `node` have children or template contents (i.e. could it be an ancestor)?
    fn has_virtual_children(&self, i: u32) -> bool {
        let n = self.node(i);
        n.first_child != NONE || self.template_contents_of(n).is_some()
    }

    /// Is `ancestor` on the (virtual) ancestor chain of `start`, `start` included? The walk is
    /// bounded by `limits.max_depth`.
    fn is_inclusive_ancestor(&self, ancestor: u32, start: u32) -> Result<bool, DomError> {
        let mut cur = start;
        let mut steps = 0u32;
        while cur != NONE {
            if cur == ancestor {
                return Ok(true);
            }
            steps += 1;
            if steps > self.limits.max_depth {
                return Err(DomError::LimitExceeded);
            }
            cur = self.virtual_parent(cur);
        }
        Ok(false)
    }

    /// Link the detached `child` under `parent` before `reference` (or at the end).
    fn link(&mut self, parent: u32, child: u32, reference: Option<u32>) {
        let prev = match reference {
            Some(r) => self.node(r).prev_sibling,
            None => self.node(parent).last_child,
        };
        let next = reference.unwrap_or(NONE);
        {
            let c = self.nm(child);
            c.parent = parent;
            c.prev_sibling = prev;
            c.next_sibling = next;
        }
        if prev != NONE {
            self.nm(prev).next_sibling = child;
        } else {
            self.nm(parent).first_child = child;
        }
        if next != NONE {
            self.nm(next).prev_sibling = child;
        } else {
            self.nm(parent).last_child = child;
        }
    }

    /// Remove `i` from its parent's child list.
    fn unlink(&mut self, i: u32) {
        let (p, prev, next) = {
            let n = self.node(i);
            (n.parent, n.prev_sibling, n.next_sibling)
        };
        if p == NONE {
            return;
        }
        if prev != NONE {
            self.nm(prev).next_sibling = next;
        } else {
            self.nm(p).first_child = next;
        }
        if next != NONE {
            self.nm(next).prev_sibling = prev;
        } else {
            self.nm(p).last_child = prev;
        }
        let n = self.nm(i);
        n.parent = NONE;
        n.prev_sibling = NONE;
        n.next_sibling = NONE;
    }

    fn insert(
        &mut self,
        parent: NodeId,
        child: NodeId,
        reference: Option<NodeId>,
        v: u64,
        obs: &mut Observer,
    ) -> Result<(), DomError> {
        let p = self.live_index(parent)?;
        let c = self.live_index(child)?;
        let r = match reference {
            Some(r) => Some(self.live_index(r)?),
            None => None,
        };
        let pk = self.node(p).kind;
        if !pk.can_have_children() {
            return Err(DomError::WrongKind);
        }
        let cn = self.node(c);
        match cn.kind {
            RawKind::Document | RawKind::DocumentFragment | RawKind::Free => {
                return Err(DomError::HierarchyRequest);
            }
            RawKind::DocumentType if pk != RawKind::Document => {
                return Err(DomError::HierarchyRequest);
            }
            _ => {}
        }
        if cn.parent != NONE || p == c {
            return Err(DomError::HierarchyRequest);
        }
        if let Some(r) = r {
            if self.node(r).parent != p {
                return Err(DomError::HierarchyRequest);
            }
        }
        if self.has_virtual_children(c) && self.is_inclusive_ancestor(c, p)? {
            return Err(DomError::HierarchyRequest);
        }
        self.link(p, c, r);
        let record = self.inserted_record(c);
        emit(obs, v, &record);
        Ok(())
    }

    fn reparent_children(
        &mut self,
        from: NodeId,
        to: NodeId,
        v: u64,
        obs: &mut Observer,
    ) -> Result<(), DomError> {
        let f = self.live_index(from)?;
        let t = self.live_index(to)?;
        let tk = self.node(t).kind;
        if !tk.can_have_children() {
            return Err(DomError::WrongKind);
        }
        if f == t {
            return Err(DomError::HierarchyRequest);
        }
        if self.node(f).first_child == NONE {
            return Ok(());
        }
        if self.is_inclusive_ancestor(f, t)? {
            return Err(DomError::HierarchyRequest);
        }
        if tk != RawKind::Document {
            let mut c = self.node(f).first_child;
            let mut steps = 0u32;
            while c != NONE && steps <= self.nodes.slot_count() {
                if self.node(c).kind == RawKind::DocumentType {
                    return Err(DomError::HierarchyRequest);
                }
                c = self.node(c).next_sibling;
                steps += 1;
            }
        }
        let mut c = self.node(f).first_child;
        while c != NONE {
            let next = self.node(c).next_sibling;
            let detached = self.detached_record(c);
            self.unlink(c);
            emit(obs, v, &detached);
            self.link(t, c, None);
            let inserted = self.inserted_record(c);
            emit(obs, v, &inserted);
            c = next;
        }
        Ok(())
    }

    fn destroy(&mut self, node: NodeId, v: u64, obs: &mut Observer) -> Result<(), DomError> {
        let r = self.live_index(node)?;
        if node == self.root {
            return Err(DomError::HierarchyRequest);
        }
        if let Some(host) = self.node(r).template_host() {
            self.clear_template_contents_of(host);
            let f = self.nm(r);
            f.flags &= !FLAG_TEMPLATE_CONTENTS;
            f.data = NONE;
        }
        if self.node(r).parent != NONE {
            let record = self.detached_record(r);
            self.unlink(r);
            emit(obs, v, &record);
        }
        // Post-order free without recursion: descend to a leaf through first children (and
        // template contents, temporarily linked as the only child), free it, step to its
        // parent, repeat. Every step descends or frees one node, so the loop is O(subtree).
        let mut cur = r;
        loop {
            let first = self.node(cur).first_child;
            if first != NONE {
                cur = first;
                continue;
            }
            if let Some(tc) = self.template_contents_of(self.node(cur)) {
                self.clear_template_contents_of(cur);
                {
                    let f = self.nm(tc);
                    f.flags &= !FLAG_TEMPLATE_CONTENTS;
                    f.data = NONE;
                    f.parent = cur;
                }
                let t = self.nm(cur);
                t.first_child = tc;
                t.last_child = tc;
                cur = tc;
                continue;
            }
            let parent = self.node(cur).parent;
            if cur != r {
                self.unlink(cur);
            }
            self.free_node(cur);
            if cur == r || parent == NONE {
                break;
            }
            cur = parent;
        }
        emit(obs, v, &MutationRecord::Destroyed { node });
        Ok(())
    }

    /// Release the side-table records of `i` and return its slot to the arena.
    fn free_node(&mut self, i: u32) {
        let n = self.node(i).clone();
        match n.kind {
            RawKind::Element => {
                if let Some(e) = self.elements.get(n.data as usize).copied() {
                    let start = e.attrs_start as usize;
                    let end = start + usize::from(e.attrs_len);
                    for a in self.attrs.get(start..end).unwrap_or(&[]) {
                        self.attr_values.mark_wasted(a.value);
                    }
                    self.attrs_wasted = self.attrs_wasted.saturating_add(u32::from(e.attrs_cap));
                    if e.rare != NONE {
                        if let Some(rd) = self.rare.get_mut(e.rare as usize) {
                            *rd = RareData::default();
                            self.free_rare.push(e.rare);
                        }
                    }
                    self.free_elements.push(n.data);
                }
            }
            RawKind::Text | RawKind::Comment => {
                if let Some(r) = self.texts.get_mut(n.data as usize) {
                    self.text.mark_wasted(*r);
                    *r = StrRange::default();
                    self.free_texts.push(n.data);
                }
            }
            RawKind::DocumentType => {
                if let Some(d) = self.doctypes.get_mut(n.data as usize) {
                    let old = core::mem::take(d);
                    self.text.mark_wasted(old.name);
                    self.text.mark_wasted(old.public_id);
                    self.text.mark_wasted(old.system_id);
                    self.free_doctypes.push(n.data);
                }
            }
            RawKind::Document | RawKind::DocumentFragment | RawKind::Free => {}
        }
        if let Some(id) = self.id_of(i) {
            self.nodes.remove(id);
        }
    }

    fn clear_template_contents_of(&mut self, template: u32) {
        let n = self.node(template);
        if n.kind != RawKind::Element {
            return;
        }
        let Some(e) = self.elements.get(n.data as usize) else {
            return;
        };
        if let Some(rd) = self.rare.get_mut(e.rare as usize) {
            rd.template_contents = None;
        }
    }

    fn element_index(&self, element: NodeId) -> Result<(u32, usize), DomError> {
        let i = self.live_index(element)?;
        let n = self.node(i);
        if n.kind != RawKind::Element {
            return Err(DomError::WrongKind);
        }
        Ok((i, n.data as usize))
    }

    fn find_attr(&self, e: &ElementData, ns: Namespace, name: Atom) -> Option<usize> {
        let start = e.attrs_start as usize;
        let attrs = self
            .attrs
            .get(start..start + usize::from(e.attrs_len))
            .unwrap_or(&[]);
        attrs
            .iter()
            .position(|a| a.name == name && a.ns == ns)
            .map(|p| start + p)
    }

    /// `fresh`: the caller knows the element has no `(ns, name)` attribute yet (skips the
    /// linear search).
    #[allow(clippy::too_many_arguments)]
    fn set_attribute(
        &mut self,
        element: NodeId,
        ns: Namespace,
        name: Atom,
        value: &str,
        fresh: bool,
        v: u64,
        obs: &mut Observer,
    ) -> Result<(), DomError> {
        let (i, d) = self.element_index(element)?;
        if !self.atoms.contains(name) {
            return Err(DomError::WrongKind);
        }
        let mut e = *self.elements.get(d).ok_or(DomError::StaleNode)?;
        let id = self.id_of(i).unwrap_or(element);
        if let Some(pos) = (!fresh).then(|| self.find_attr(&e, ns, name)).flatten() {
            let new = push_str(&mut self.attr_values, value)?;
            let old = match self.attrs.get_mut(pos) {
                Some(a) => core::mem::replace(&mut a.value, new),
                None => StrRange::default(),
            };
            self.attr_values.mark_wasted(old);
            let rec = MutationRecord::AttributeChanged {
                element: id,
                ns,
                name,
                old: Some(self.attr_values.get(old)),
                new: Some(self.attr_values.get(new)),
            };
            emit(obs, v, &rec);
            return Ok(());
        }
        let max = self.limits.max_attrs_per_element;
        if e.attrs_len >= max {
            return Err(DomError::LimitExceeded);
        }
        let needs_room = e.attrs_len == e.attrs_cap;
        let at_end = e.attrs_start as usize + usize::from(e.attrs_cap) == self.attrs.len();
        let new_cap = if needs_room {
            e.attrs_cap.saturating_mul(2).max(4).min(max)
        } else {
            e.attrs_cap
        };
        if needs_room {
            let extra = if at_end {
                usize::from(new_cap - e.attrs_cap)
            } else {
                usize::from(new_cap)
            };
            if self.attrs.len() + extra > NONE as usize {
                return Err(DomError::LimitExceeded);
            }
        }
        let new = push_str(&mut self.attr_values, value)?;
        if needs_room {
            if at_end {
                let grow = usize::from(new_cap - e.attrs_cap);
                self.attrs.extend(core::iter::repeat_n(Attr::BLANK, grow));
            } else {
                let start = e.attrs_start as usize;
                let new_start = self.attrs.len();
                self.attrs
                    .extend_from_within(start..start + usize::from(e.attrs_len));
                let pad = usize::from(new_cap - e.attrs_len);
                self.attrs.extend(core::iter::repeat_n(Attr::BLANK, pad));
                if let Some(old) = self.attrs.get_mut(start..start + usize::from(e.attrs_cap)) {
                    old.fill(Attr::BLANK);
                }
                self.attrs_wasted = self.attrs_wasted.saturating_add(u32::from(e.attrs_cap));
                e.attrs_start = new_start as u32;
            }
            e.attrs_cap = new_cap;
        }
        let slot = e.attrs_start as usize + usize::from(e.attrs_len);
        if let Some(a) = self.attrs.get_mut(slot) {
            *a = Attr {
                name,
                ns,
                value: new,
            };
        }
        e.attrs_len += 1;
        if let Some(rec) = self.elements.get_mut(d) {
            *rec = e;
        }
        let rec = MutationRecord::AttributeChanged {
            element: id,
            ns,
            name,
            old: None,
            new: Some(self.attr_values.get(new)),
        };
        emit(obs, v, &rec);
        Ok(())
    }

    /// Several `set_attribute`s in one op, in order. Which names are new is decided with a
    /// hash set, so the cost is linear in the number of attributes (the parser sets every
    /// attribute of a start tag at once). Ids, atoms and limits are checked before anything
    /// changes.
    fn set_attributes(
        &mut self,
        element: NodeId,
        attrs: &[(Namespace, Atom, &str)],
        v: u64,
        obs: &mut Observer,
    ) -> Result<(), DomError> {
        let (_, d) = self.element_index(element)?;
        if attrs.iter().any(|&(_, n, _)| !self.atoms.contains(n)) {
            return Err(DomError::WrongKind);
        }
        let e = *self.elements.get(d).ok_or(DomError::StaleNode)?;
        let start = e.attrs_start as usize;
        let mut seen: std::collections::HashSet<(Namespace, Atom)> = self
            .attrs
            .get(start..start + usize::from(e.attrs_len))
            .unwrap_or(&[])
            .iter()
            .map(|a| (a.ns, a.name))
            .collect();
        let mut fresh = Vec::with_capacity(attrs.len());
        let mut new_count = 0usize;
        let mut bytes = 0u64;
        for &(ns, name, value) in attrs {
            let is_new = seen.insert((ns, name));
            new_count += usize::from(is_new);
            fresh.push(is_new);
            bytes += value.len() as u64;
        }
        if usize::from(e.attrs_len) + new_count > usize::from(self.limits.max_attrs_per_element)
            || self.attr_values.len() as u64 + bytes > u64::from(self.attr_values.max_bytes())
        {
            return Err(DomError::LimitExceeded);
        }
        for (&(ns, name, value), is_new) in attrs.iter().zip(fresh) {
            self.set_attribute(element, ns, name, value, is_new, v, obs)?;
        }
        Ok(())
    }

    fn remove_attribute(
        &mut self,
        element: NodeId,
        ns: Namespace,
        name: Atom,
        v: u64,
        obs: &mut Observer,
    ) -> Result<bool, DomError> {
        let (i, d) = self.element_index(element)?;
        let mut e = *self.elements.get(d).ok_or(DomError::StaleNode)?;
        let Some(pos) = self.find_attr(&e, ns, name) else {
            return Ok(false);
        };
        let end = e.attrs_start as usize + usize::from(e.attrs_len);
        let old = self.attrs.get(pos).map(|a| a.value).unwrap_or_default();
        if pos < end {
            self.attrs.copy_within(pos + 1..end, pos);
            if let Some(last) = self.attrs.get_mut(end - 1) {
                *last = Attr::BLANK;
            }
        }
        e.attrs_len -= 1;
        if let Some(rec) = self.elements.get_mut(d) {
            *rec = e;
        }
        self.attr_values.mark_wasted(old);
        let id = self.id_of(i).unwrap_or(element);
        let rec = MutationRecord::AttributeChanged {
            element: id,
            ns,
            name,
            old: Some(self.attr_values.get(old)),
            new: None,
        };
        emit(obs, v, &rec);
        Ok(true)
    }

    fn set_template_contents(
        &mut self,
        template: NodeId,
        fragment: NodeId,
        v: u64,
        obs: &mut Observer,
    ) -> Result<(), DomError> {
        let t = self.live_index(template)?;
        let f = self.live_index(fragment)?;
        let tn = self.node(t);
        if tn.kind != RawKind::Element || tn.ns != Namespace::Html || tn.name != atoms::TEMPLATE {
            return Err(DomError::WrongKind);
        }
        let fnode = self.node(f);
        if fnode.kind != RawKind::DocumentFragment {
            return Err(DomError::WrongKind);
        }
        match fnode.template_host() {
            Some(host) if host == t => {
                emit(
                    obs,
                    v,
                    &MutationRecord::TemplateContentsSet { template, fragment },
                );
                return Ok(());
            }
            Some(_) => return Err(DomError::HierarchyRequest),
            None => {}
        }
        if self.is_inclusive_ancestor(f, t)? {
            return Err(DomError::HierarchyRequest);
        }
        let d = tn.data as usize;
        let e = *self.elements.get(d).ok_or(DomError::StaleNode)?;
        if e.rare == NONE && self.free_rare.is_empty() && self.rare.len() >= NONE as usize {
            return Err(DomError::LimitExceeded);
        }
        // Unhook previous contents, if any.
        if let Some(old) = self.template_contents_of(self.node(t)) {
            let o = self.nm(old);
            o.flags &= !FLAG_TEMPLATE_CONTENTS;
            o.data = NONE;
        }
        let rare_index = if e.rare == NONE {
            let ri = take_slot(&mut self.rare, &mut self.free_rare, RareData::default());
            if let Some(rec) = self.elements.get_mut(d) {
                rec.rare = ri;
            }
            ri
        } else {
            e.rare
        };
        if let Some(rd) = self.rare.get_mut(rare_index as usize) {
            rd.template_contents = Some(fragment);
        }
        let fm = self.nm(f);
        fm.flags |= FLAG_TEMPLATE_CONTENTS;
        fm.data = t;
        emit(
            obs,
            v,
            &MutationRecord::TemplateContentsSet { template, fragment },
        );
        Ok(())
    }

    /// Rebuild every side table without waste and release spare capacity. Ids are unchanged.
    fn compact(&mut self) {
        let Store {
            nodes,
            elements,
            free_elements,
            attrs,
            attrs_wasted,
            attr_values,
            texts,
            free_texts,
            text,
            doctypes,
            free_doctypes,
            rare,
            free_rare,
            atoms,
            ..
        } = self;
        let mut n_el = 0usize;
        let mut n_attr = 0usize;
        let mut attr_bytes = 0usize;
        let mut n_text = 0usize;
        let mut text_bytes = 0usize;
        let mut n_doc = 0usize;
        let mut n_rare = 0usize;
        for (_, n) in nodes.iter() {
            match n.kind {
                RawKind::Element => {
                    n_el += 1;
                    if let Some(e) = elements.get(n.data as usize) {
                        let s = e.attrs_start as usize;
                        let list = attrs.get(s..s + usize::from(e.attrs_len)).unwrap_or(&[]);
                        n_attr += list.len();
                        attr_bytes += list.iter().map(|a| a.value.len as usize).sum::<usize>();
                        if rare
                            .get(e.rare as usize)
                            .is_some_and(|r| r.template_contents.is_some())
                        {
                            n_rare += 1;
                        }
                    }
                }
                RawKind::Text | RawKind::Comment => {
                    n_text += 1;
                    text_bytes += texts.get(n.data as usize).map_or(0, |r| r.len as usize);
                }
                RawKind::DocumentType => {
                    n_doc += 1;
                    if let Some(d) = doctypes.get(n.data as usize) {
                        text_bytes += (d.name.len + d.public_id.len + d.system_id.len) as usize;
                    }
                }
                _ => {}
            }
        }
        let mut new_elements = Vec::with_capacity(n_el);
        let mut new_attrs = Vec::with_capacity(n_attr);
        let mut new_values = StrBuf::with_capacity(attr_bytes, attr_values.max_bytes());
        let mut new_texts = Vec::with_capacity(n_text);
        let mut new_text = StrBuf::with_capacity(text_bytes, text.max_bytes());
        let mut new_doctypes = Vec::with_capacity(n_doc);
        let mut new_rare = Vec::with_capacity(n_rare);
        // Copying into fresh buffers of the same limits cannot exceed them (the live data
        // already fit); a failure would only lose the string, never corrupt structure.
        let copy = |dst: &mut StrBuf, s: &str| dst.push(s).unwrap_or_default();
        for (_, n) in nodes.iter_mut() {
            match n.kind {
                RawKind::Element => {
                    let e = elements
                        .get(n.data as usize)
                        .copied()
                        .unwrap_or(ElementData {
                            attrs_start: 0,
                            attrs_len: 0,
                            attrs_cap: 0,
                            rare: NONE,
                        });
                    let s = e.attrs_start as usize;
                    let start = new_attrs.len() as u32;
                    for a in attrs.get(s..s + usize::from(e.attrs_len)).unwrap_or(&[]) {
                        new_attrs.push(Attr {
                            value: copy(&mut new_values, attr_values.get(a.value)),
                            ..*a
                        });
                    }
                    let tc = rare.get(e.rare as usize).and_then(|r| r.template_contents);
                    let rare_index = match tc {
                        Some(_) => {
                            new_rare.push(RareData {
                                template_contents: tc,
                            });
                            (new_rare.len() - 1) as u32
                        }
                        None => NONE,
                    };
                    n.data = new_elements.len() as u32;
                    new_elements.push(ElementData {
                        attrs_start: start,
                        attrs_len: e.attrs_len,
                        attrs_cap: e.attrs_len,
                        rare: rare_index,
                    });
                }
                RawKind::Text | RawKind::Comment => {
                    let r = texts.get(n.data as usize).copied().unwrap_or_default();
                    n.data = new_texts.len() as u32;
                    new_texts.push(copy(&mut new_text, text.get(r)));
                }
                RawKind::DocumentType => {
                    let d = doctypes.get(n.data as usize).copied().unwrap_or_default();
                    n.data = new_doctypes.len() as u32;
                    new_doctypes.push(DoctypeData {
                        name: copy(&mut new_text, text.get(d.name)),
                        public_id: copy(&mut new_text, text.get(d.public_id)),
                        system_id: copy(&mut new_text, text.get(d.system_id)),
                    });
                }
                _ => {}
            }
        }
        *elements = new_elements;
        *attrs = new_attrs;
        *attrs_wasted = 0;
        *attr_values = new_values;
        *texts = new_texts;
        *text = new_text;
        *doctypes = new_doctypes;
        *rare = new_rare;
        *free_elements = Vec::new();
        *free_texts = Vec::new();
        *free_doctypes = Vec::new();
        *free_rare = Vec::new();
        attr_values.shrink_to_fit();
        text.shrink_to_fit();
        nodes.shrink_to_fit();
        atoms.shrink_to_fit();
    }

    // ---------------------------------------------------------------- invariants

    /// Structural self-check (feature `invariants`). Returns a description of the first
    /// violation found.
    #[cfg(any(test, feature = "invariants"))]
    pub(crate) fn check_invariants(&self) -> Result<(), String> {
        let slots = self.nodes.slot_count() as usize;
        let live = self.nodes.live() as usize;
        let root = self
            .live_index(self.root)
            .map_err(|_| "root is dead".to_string())?;
        if self.node(root).kind != RawKind::Document || self.node(root).parent != NONE {
            return Err("root is not a parentless Document".into());
        }
        let mut count = 0usize;
        let mut el_seen = vec![false; self.elements.len()];
        let mut text_seen = vec![false; self.texts.len()];
        let mut doc_seen = vec![false; self.doctypes.len()];
        let mut rare_seen = vec![false; self.rare.len()];
        let mut attr_ranges: Vec<(usize, usize)> = Vec::new();
        let ok_link = |l: u32| l == NONE || self.node_opt(l).is_some();
        for (id, n) in self.nodes.iter() {
            count += 1;
            let i = id.index();
            for (what, l) in [
                ("parent", n.parent),
                ("first_child", n.first_child),
                ("last_child", n.last_child),
                ("prev_sibling", n.prev_sibling),
                ("next_sibling", n.next_sibling),
            ] {
                if !ok_link(l) {
                    return Err(format!("node {i}: {what} link {l} is dead"));
                }
            }
            if (n.first_child == NONE) != (n.last_child == NONE) {
                return Err(format!("node {i}: first/last child disagree"));
            }
            if n.first_child != NONE {
                if !n.kind.can_have_children() {
                    return Err(format!("node {i}: {:?} has children", n.kind));
                }
                let f = self.node(n.first_child);
                let l = self.node(n.last_child);
                if f.parent != i || f.prev_sibling != NONE {
                    return Err(format!("node {i}: first child links wrong"));
                }
                if l.parent != i || l.next_sibling != NONE {
                    return Err(format!("node {i}: last child links wrong"));
                }
            }
            if n.parent == NONE {
                if n.prev_sibling != NONE || n.next_sibling != NONE {
                    return Err(format!("node {i}: siblings without parent"));
                }
            } else {
                let p = self.node(n.parent);
                if matches!(n.kind, RawKind::Document | RawKind::DocumentFragment) {
                    return Err(format!("node {i}: {:?} has a parent", n.kind));
                }
                match n.prev_sibling {
                    NONE if p.first_child != i => {
                        return Err(format!("node {i}: no prev but not first child"));
                    }
                    NONE => {}
                    s if self.node(s).next_sibling != i || self.node(s).parent != n.parent => {
                        return Err(format!("node {i}: prev sibling link mismatch"));
                    }
                    _ => {}
                }
                match n.next_sibling {
                    NONE if p.last_child != i => {
                        return Err(format!("node {i}: no next but not last child"));
                    }
                    NONE => {}
                    s if self.node(s).prev_sibling != i || self.node(s).parent != n.parent => {
                        return Err(format!("node {i}: next sibling link mismatch"));
                    }
                    _ => {}
                }
            }
            if n.kind != RawKind::Element && n.name != Atom::EMPTY {
                return Err(format!("node {i}: non-element with a name"));
            }
            if !self.atoms.contains(n.name) {
                return Err(format!("node {i}: name atom not from this document"));
            }
            let mark = |seen: &mut Vec<bool>, what: &str| -> Result<(), String> {
                match seen.get_mut(n.data as usize) {
                    Some(s) if !*s => {
                        *s = true;
                        Ok(())
                    }
                    Some(_) => Err(format!("node {i}: {what} record shared")),
                    None => Err(format!("node {i}: {what} record out of range")),
                }
            };
            match n.kind {
                RawKind::Element => {
                    mark(&mut el_seen, "element")?;
                    let e = self
                        .elements
                        .get(n.data as usize)
                        .copied()
                        .ok_or("element")?;
                    if e.attrs_len > e.attrs_cap {
                        return Err(format!("node {i}: attrs_len > attrs_cap"));
                    }
                    let s = e.attrs_start as usize;
                    let end = s + usize::from(e.attrs_cap);
                    if end > self.attrs.len() {
                        return Err(format!("node {i}: attribute range outside pool"));
                    }
                    if e.attrs_cap > 0 {
                        attr_ranges.push((s, end));
                    }
                    for a in self.element_attrs(n) {
                        if a.value.end() as usize > self.attr_values.len() {
                            return Err(format!("node {i}: attribute value outside buffer"));
                        }
                        if !self.atoms.contains(a.name) {
                            return Err(format!("node {i}: attribute atom not from document"));
                        }
                    }
                    if e.rare != NONE {
                        match rare_seen.get_mut(e.rare as usize) {
                            Some(s) if !*s => *s = true,
                            _ => return Err(format!("node {i}: rare record shared/out of range")),
                        }
                        if let Some(tc) = self
                            .rare
                            .get(e.rare as usize)
                            .and_then(|r| r.template_contents)
                        {
                            let f = self
                                .get(tc)
                                .ok_or_else(|| format!("node {i}: template contents dead"))?;
                            if f.template_host() != Some(i) {
                                return Err(format!("node {i}: contents fragment not hosted here"));
                            }
                        }
                    }
                }
                RawKind::Text | RawKind::Comment => {
                    mark(&mut text_seen, "text")?;
                    let r = self.texts.get(n.data as usize).copied().unwrap_or_default();
                    if r.end() as usize > self.text.len() {
                        return Err(format!("node {i}: text outside buffer"));
                    }
                }
                RawKind::DocumentType => mark(&mut doc_seen, "doctype")?,
                RawKind::DocumentFragment => {
                    if let Some(host) = n.template_host() {
                        let h = self.node_opt(host).ok_or("contents host dead")?;
                        let contents = self
                            .template_contents_of(h)
                            .ok_or_else(|| format!("node {i}: host has no contents"))?;
                        if contents != i {
                            return Err(format!("node {i}: host points elsewhere"));
                        }
                    }
                }
                RawKind::Document => {
                    if i != root {
                        return Err(format!("node {i}: second Document node"));
                    }
                }
                RawKind::Free => return Err(format!("node {i}: live node marked free")),
            }
        }
        if count != live {
            return Err(format!("live count {live} but {count} live slots"));
        }
        for (list, seen, what) in [
            (&self.free_elements, &el_seen, "element"),
            (&self.free_texts, &text_seen, "text"),
            (&self.free_doctypes, &doc_seen, "doctype"),
            (&self.free_rare, &rare_seen, "rare"),
        ] {
            for &f in list {
                if seen.get(f as usize).copied().unwrap_or(true) {
                    return Err(format!("free {what} record {f} is in use or out of range"));
                }
            }
        }
        attr_ranges.sort_unstable();
        for w in attr_ranges.windows(2) {
            if let [a, b] = w {
                if a.1 > b.0 {
                    return Err("attribute ranges overlap".into());
                }
            }
        }
        // No cycles: a link walk from every parentless node must visit each live node once.
        let mut root_of = vec![NONE; slots];
        let mut total = 0usize;
        for (id, n) in self.nodes.iter() {
            if n.parent != NONE {
                continue;
            }
            let start = id.index();
            let mut cur = start;
            loop {
                match root_of.get_mut(cur as usize) {
                    Some(r) if *r == NONE => *r = start,
                    _ => return Err(format!("cycle or shared node at {cur}")),
                }
                total += 1;
                if total > live {
                    return Err("tree walk visited more nodes than are live".into());
                }
                let c = self.node(cur);
                if c.first_child != NONE {
                    cur = c.first_child;
                    continue;
                }
                let mut up = cur;
                loop {
                    if up == start {
                        break;
                    }
                    let u = self.node(up);
                    if u.next_sibling != NONE {
                        cur = u.next_sibling;
                        break;
                    }
                    up = u.parent;
                    if up == NONE {
                        return Err("walk escaped its root".into());
                    }
                }
                if up == start {
                    break;
                }
            }
        }
        if total != live {
            return Err(format!(
                "{} live nodes unreachable from any root",
                live - total
            ));
        }
        // No cycles through template contents. Each tree is now known to be acyclic, so only
        // the tree-to-tree edges remain: a contents fragment's tree points to the tree of its
        // host template. Follow those edges with three-colour marking (O(number of trees)).
        let mut colour = vec![0u8; slots]; // 0 = unvisited, 1 = on the current path, 2 = done
        for (id, n) in self.nodes.iter() {
            if n.parent != NONE {
                continue;
            }
            let mut path = Vec::new();
            let mut cur = id.index();
            loop {
                match colour.get(cur as usize).copied() {
                    Some(0) => {}
                    Some(1) => return Err(format!("template contents cycle through {cur}")),
                    _ => break,
                }
                if let Some(c) = colour.get_mut(cur as usize) {
                    *c = 1;
                }
                path.push(cur);
                let next = match self.node(cur).template_host() {
                    Some(host) => root_of.get(host as usize).copied().unwrap_or(NONE),
                    None => NONE,
                };
                if next == NONE {
                    break;
                }
                cur = next;
            }
            for p in path {
                if let Some(c) = colour.get_mut(p as usize) {
                    *c = 2;
                }
            }
        }
        Ok(())
    }
}

/// Push `s` into `buf` (empty strings take no space).
fn push_str(buf: &mut StrBuf, s: &str) -> Result<StrRange, DomError> {
    if s.is_empty() {
        return Ok(StrRange::default());
    }
    buf.push(s).map_err(|_| DomError::LimitExceeded)
}

/// Store `value` in a free slot of `table` (from `free`) or append it; returns the index.
/// Callers check the `u32` range first.
fn take_slot<T>(table: &mut Vec<T>, free: &mut Vec<u32>, value: T) -> u32 {
    if let Some(i) = free.pop() {
        if let Some(slot) = table.get_mut(i as usize) {
            *slot = value;
            return i;
        }
    }
    table.push(value);
    (table.len() - 1) as u32
}

#[cfg(test)]
mod corruption_tests {
    //! The checker must catch broken structure (these states are unreachable through `Op`).

    use super::*;
    use crate::Document;

    fn sample() -> (Document, NodeId, NodeId) {
        let mut doc = Document::new();
        let root = doc.root();
        let a = doc.create_element(Namespace::Html, atoms::DIV).unwrap();
        let b = doc.create_element(Namespace::Html, atoms::P).unwrap();
        doc.append_child(root, a).unwrap();
        doc.append_child(a, b).unwrap();
        doc.set_attribute(b, Namespace::None, atoms::ID, "x")
            .unwrap();
        assert!(doc.check_invariants().is_ok());
        (doc, a, b)
    }

    #[test]
    fn detects_broken_links() {
        let (mut doc, _, b) = sample();
        doc.store.nm(b.index()).parent = NONE;
        assert!(doc.check_invariants().is_err());

        let (mut doc, a, _) = sample();
        doc.store.nm(a.index()).next_sibling = a.index();
        assert!(doc.check_invariants().is_err());
    }

    #[test]
    fn detects_cycles() {
        // Child and parent point at each other and are cut off from the root.
        let (mut doc, a, b) = sample();
        let root = doc.root().index();
        doc.store.nm(root).first_child = NONE;
        doc.store.nm(root).last_child = NONE;
        doc.store.nm(a.index()).parent = b.index();
        doc.store.nm(b.index()).first_child = a.index();
        doc.store.nm(b.index()).last_child = a.index();
        assert!(doc.check_invariants().is_err());
    }

    #[test]
    fn detects_shared_side_records() {
        let (mut doc, a, b) = sample();
        let shared = doc.store.node(b.index()).data;
        doc.store.nm(a.index()).data = shared;
        assert!(doc.check_invariants().is_err());
    }
}
