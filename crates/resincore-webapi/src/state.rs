//! The realm's host state: the document, the hooks, the interface prototypes, timers and
//! animation-frame callbacks; and the `NodeId` ↔ [`HostId`] mapping behind the weak
//! wrapper table (phase-4 design §7.4).
//!
//! Wrappers are kept by group ([`HostGroup`]): every wrapper of a node in the document is
//! retained (so expando properties and, later, listeners survive while the node is in the
//! tree); the wrappers of a detached subtree live while any of them is reachable from
//! JavaScript and die together, so a JS ↔ DOM cycle in a removed subtree is collected.

use std::any::Any;
use std::collections::HashMap;
use std::num::NonZeroU32;

use resincore_dom::{Document, NodeId};
use resincore_script::vm::{HostGroup, HostId, HostState, ObjRef, RootId};

use crate::ReadyState;
use crate::generated::InterfaceId;
use crate::hooks::HostHooks;

/// The [`HostId`] of a node: generation in the high half, index in the low half (never 0,
/// since generations start at 1).
pub(crate) fn node_host_id(n: NodeId) -> HostId {
    (u64::from(n.generation().get()) << 32) | u64::from(n.index())
}

/// The node of a [`HostId`] from [`node_host_id`].
pub(crate) fn node_from_host_id(id: HostId) -> Option<NodeId> {
    let generation = NonZeroU32::new((id >> 32) as u32)?;
    Some(NodeId::from_raw_parts(id as u32, generation))
}

/// Most live timers per realm.
pub(crate) const MAX_TIMERS: usize = 100_000;
/// Most pending animation-frame callbacks per realm.
pub(crate) const MAX_FRAME_CALLBACKS: usize = 100_000;

/// A pending `setTimeout`/`setInterval`.
pub(crate) struct Timer {
    pub(crate) callback: RootId,
    pub(crate) args: Vec<RootId>,
    pub(crate) repeat: bool,
}

/// What `navigator` reports (HTML §8.9.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavigatorInfo {
    /// `navigator.userAgent` (also the `User-Agent` request header).
    pub user_agent: String,
    /// `navigator.platform`.
    pub platform: String,
    /// `navigator.language`, then the rest of `navigator.languages` (BCP 47 tags).
    pub languages: Vec<String>,
    /// `navigator.hardwareConcurrency`.
    pub hardware_concurrency: u32,
}

impl Default for NavigatorInfo {
    fn default() -> Self {
        NavigatorInfo {
            user_agent: "Mozilla/5.0 ResinCore".into(),
            platform: String::new(),
            languages: vec!["en-US".into()],
            hardware_concurrency: 1,
        }
    }
}

/// What a document knows about where it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentInfo {
    /// The document's URL (`document.URL`, `location`).
    pub url: String,
    /// The encoding name (`document.characterSet`).
    pub charset: String,
    /// `document.contentType`.
    pub content_type: String,
}

impl Default for DocumentInfo {
    fn default() -> Self {
        DocumentInfo {
            url: "about:blank".into(),
            charset: "UTF-8".into(),
            content_type: "text/html".into(),
        }
    }
}

/// The realm's state inside the runtime ([`HostState`]).
pub struct WebState {
    pub(crate) document: Document,
    pub(crate) hooks: Box<dyn HostHooks>,
    protos: [Option<ObjRef>; InterfaceId::COUNT],
    pub(crate) timers: HashMap<i32, Timer>,
    pub(crate) next_timer: i32,
    pub(crate) frames: Vec<(u32, RootId)>,
    pub(crate) next_frame: u32,
    pub(crate) ready_state: ReadyState,
    pub(crate) info: DocumentInfo,
    pub(crate) navigator: NavigatorInfo,
    /// `location`, `navigator` and `performance` (created on first use, rooted).
    pub(crate) singletons: [Option<ObjRef>; 3],
    /// The first listener of the window (a chain of listener objects, rooted).
    pub(crate) window_listeners: Option<RootId>,
}

/// Index into [`WebState::singletons`].
pub(crate) const LOCATION: usize = 0;
/// Index into [`WebState::singletons`].
pub(crate) const NAVIGATOR: usize = 1;
/// Index into [`WebState::singletons`].
pub(crate) const PERFORMANCE: usize = 2;

impl WebState {
    pub(crate) fn new(document: Document, hooks: Box<dyn HostHooks>) -> WebState {
        WebState {
            document,
            hooks,
            protos: [None; InterfaceId::COUNT],
            timers: HashMap::new(),
            next_timer: 1,
            frames: Vec::new(),
            next_frame: 1,
            ready_state: ReadyState::Loading,
            info: DocumentInfo::default(),
            navigator: NavigatorInfo::default(),
            singletons: [None; 3],
            window_listeners: None,
        }
    }

    /// The prototype of `iface`'s objects (rooted by the realm).
    pub(crate) fn proto(&self, iface: InterfaceId) -> Option<ObjRef> {
        self.protos[iface as usize]
    }

    pub(crate) fn set_protos(&mut self, protos: [Option<ObjRef>; InterfaceId::COUNT]) {
        self.protos = protos;
    }
}

impl HostState for WebState {
    fn group(&self, id: HostId) -> HostGroup {
        let Some(mut n) = node_from_host_id(id).and_then(|id| self.document.get(id)) else {
            return HostGroup::Free;
        };
        // Up to the root of the tree; template contents belong to their template's tree.
        while let Some(up) = n.parent().or_else(|| n.template_host()) {
            n = up;
        }
        if n.id() == self.document.root() {
            HostGroup::Retained
        } else {
            HostGroup::Tree(node_host_id(n.id()))
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hooks::NullHooks;
    use resincore_dom::Namespace;

    #[test]
    fn host_id_round_trip() {
        let mut doc = Document::new();
        let div = doc.intern("div").unwrap();
        let e = doc.create_element(Namespace::Html, div).unwrap();
        let id = node_host_id(e);
        assert_ne!(id, 0);
        assert_eq!(node_from_host_id(id), Some(e));
        assert_eq!(node_from_host_id(42), None);
    }

    #[test]
    fn groups() {
        let mut doc = Document::new();
        let div = doc.intern("div").unwrap();
        let a = doc.create_element(Namespace::Html, div).unwrap();
        let b = doc.create_element(Namespace::Html, div).unwrap();
        doc.append_child(doc.root(), a).unwrap();
        let c = doc.create_element(Namespace::Html, div).unwrap();
        doc.append_child(b, c).unwrap();
        let s = WebState::new(doc, Box::new(NullHooks::default()));
        assert_eq!(s.group(node_host_id(a)), HostGroup::Retained);
        assert_eq!(s.group(node_host_id(c)), HostGroup::Tree(node_host_id(b)));
        assert_eq!(s.group(node_host_id(b)), HostGroup::Tree(node_host_id(b)));
        assert_eq!(s.group(7), HostGroup::Free);
    }
}
