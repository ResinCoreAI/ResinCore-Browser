//! The realm's host state: the document, the hooks, the interface prototypes, timers and
//! animation-frame callbacks; and the `NodeId` ↔ [`HostId`] mapping behind the weak
//! wrapper table (phase-4 design §7.4).
//!
//! Wrappers are kept by group ([`HostGroup`]): every wrapper of a node in the document is
//! retained (so expando properties and, later, listeners survive while the node is in the
//! tree); the wrappers of a detached subtree live while any of them is reachable from
//! JavaScript and die together, so a JS ↔ DOM cycle in a removed subtree is collected.

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::num::NonZeroU32;

use resincore_dom::{Document, NodeId};
use resincore_script::vm::{HostGroup, HostId, HostState, ModuleSource, ObjRef, RootId};

use crate::ReadyState;
use crate::generated::InterfaceId;
use crate::hooks::{HostHooks, ModuleLoadError, ModuleRequest};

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

/// Most script elements waiting for the host ([`WebState::inserted_scripts`]).
pub(crate) const MAX_INSERTED_SCRIPTS: usize = 10_000;
/// Most queued control changes and activations for the host.
pub(crate) const MAX_HOST_QUEUE: usize = 10_000;

/// What script changed of a form control (the value and checkedness live in the renderer;
/// this is the realm's copy, HTML §4.10.18 "value mode" and "checkedness").
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ControlState {
    /// The current value, once it differs from the default (`dirty value flag`).
    pub value: Option<String>,
    /// The checkedness, once it differs from the default (`dirty checkedness flag`).
    pub checked: Option<bool>,
}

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
    /// Script elements that were prepared already (HTML "already started").
    pub(crate) started_scripts: HashSet<NodeId>,
    /// External script elements script inserted, for the host to fetch and run.
    pub(crate) inserted_scripts: Vec<NodeId>,
    /// `document.currentScript`.
    pub(crate) current_script: Option<NodeId>,
    /// The focused element (the host's, kept in step by both sides).
    pub(crate) focus: Option<NodeId>,
    /// A focus change script asked for (`focus()`, `blur()`), for the host.
    pub(crate) focus_request: Option<Option<NodeId>>,
    /// Control values and checkedness.
    pub(crate) controls: HashMap<NodeId, ControlState>,
    /// Controls whose state script changed, for the host.
    pub(crate) dirty_controls: Vec<NodeId>,
    /// Elements whose activation behaviour script triggered (`click()` on a link or a submit
    /// button), for the host.
    pub(crate) activations: Vec<NodeId>,
    /// `document.visibilityState` is `visible`.
    pub(crate) visible: bool,
    /// The WP-W3 library's state (bodies, storage, random generator).
    pub(crate) w3: crate::w3::W3State,
    /// The WP-W4 library's state (posted tasks, mutation journal).
    pub(crate) w4: crate::w4::W4State,
    /// Id of the last module load the hooks were asked for.
    pub(crate) next_module: u64,
    /// `eval` and `Function` may compile strings (Content Security Policy).
    pub(crate) allow_eval: bool,
    /// The document's Content Security Policy.
    pub(crate) csp: resincore_url::csp::PolicySet,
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
            started_scripts: HashSet::new(),
            inserted_scripts: Vec::new(),
            next_module: 0,
            allow_eval: true,
            csp: resincore_url::csp::PolicySet::default(),
            current_script: None,
            focus: None,
            focus_request: None,
            controls: HashMap::new(),
            dirty_controls: Vec::new(),
            activations: Vec::new(),
            visible: true,
            w3: crate::w3::W3State::default(),
            w4: crate::w4::W4State::default(),
        }
    }

    /// The prototype of `iface`'s objects (rooted by the realm).
    pub(crate) fn proto(&self, iface: InterfaceId) -> Option<ObjRef> {
        self.protos[iface as usize]
    }

    /// Script changed the state of control `node`.
    pub(crate) fn control_changed(&mut self, node: NodeId) {
        if self.dirty_controls.len() < MAX_HOST_QUEUE && !self.dirty_controls.contains(&node) {
            self.dirty_controls.push(node);
        }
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

    /// HTML "resolve a module specifier" without import maps: a URL, or a path (`/`, `./`,
    /// `../`) against the importing module (or the document for a classic script).
    fn resolve_module(
        &mut self,
        specifier: &str,
        referrer: Option<&str>,
    ) -> Result<String, String> {
        let base = referrer.unwrap_or(&self.info.url);
        let relative = specifier.starts_with('/')
            || specifier.starts_with("./")
            || specifier.starts_with("../");
        let url = if relative {
            resincore_url::Url::parse(base)
                .ok()
                .and_then(|b| b.join(specifier).ok())
        } else {
            resincore_url::Url::parse(specifier).ok()
        };
        match url {
            Some(u) => Ok(u.as_str().to_owned()),
            None => Err(format!(
                "Failed to resolve module specifier \"{specifier}\". Relative references must                  start with either \"/\", \"./\", or \"../\"."
            )),
        }
    }

    fn load_module(&mut self, key: &str) -> ModuleSource {
        self.next_module = self.next_module.wrapping_add(1);
        let request = ModuleRequest {
            id: self.next_module,
            specifier: key.to_owned(),
            referrer: self.info.url.clone(),
        };
        match self.hooks.load_module(&request) {
            Ok(()) => ModuleSource::Pending,
            Err(ModuleLoadError::Unsupported) => {
                ModuleSource::Failed(format!("module {key} cannot be loaded here"))
            }
            Err(ModuleLoadError::BadSpecifier) => {
                ModuleSource::Failed(format!("module {key} has no usable URL"))
            }
        }
    }

    fn can_compile_strings(&mut self) -> bool {
        self.allow_eval
    }

    fn import_meta(&mut self, key: &str) -> Vec<(String, String)> {
        vec![("url".to_owned(), key.to_owned())]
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
