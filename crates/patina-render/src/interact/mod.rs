//! Interaction (phase-3 design §8–§9, WP-IX): hit testing, focus and pseudo-class state,
//! selection, copy, find, forms and editing, IME.
//!
//! Each submodule adds its own `impl Page` block:
//!
//! | Module | Contents |
//! |---|---|
//! | `index` | paint order, clips, text fragments and a band index of the current layout; DOM order |
//! | `hit` | [`Page::hit_test`], the text position under a point |
//! | `input` | [`Page::handle_input`]: hover, cursor, focus, link clicks, drags, keyboard |
//! | `text` | plain text of the document by blocks (copy, find, triple click) |
//! | `selection` | the page selection, word/block selection, [`Page::selection_text`] |
//! | `find` | [`Page::find`] |
//! | `forms` | control state, submission, [`Page::form_state`], control sizes ([`ControlSource`]) |
//! | `edit` | text editing in controls, [`Page::edit`], IME |
//! | `paint` | highlights, control contents and the caret in the display list |
//!
//! Positions in the document are `(text node, byte offset)` pairs, so they survive relayout;
//! everything derived from the fragment tree is cached under a key that changes with it.
//!
//! Known gaps (phase 3): `pointer-events` is not in the computed style yet (everything is
//! hit-testable); scroll containers (WP-L1) are not offset in hit testing; the `<select>`
//! popup is not drawn (the keyboard changes the selection); `find`, `edit` and `ime_*` get no
//! scroll offset and use the last one `handle_input` saw.

mod edit;
mod find;
mod forms;
mod hit;
mod index;
mod input;
mod paint;
mod selection;
mod text;

use patina_css::ElementState;
use patina_dom::{Document, NodeId, NodeKind, NodeRef};
use patina_encoding::Encoding;
use patina_ipc::types::CursorKind;

pub use forms::ControlSource;

use crate::page::Page;

/// Pointer state between events.
#[derive(Debug, Default)]
pub(crate) struct PointerState {
    /// Primary button is down: where (document 1/64 px) and on which link / element.
    pub down: Option<PressState>,
    /// Last cursor sent to the host.
    pub cursor: Option<CursorKind>,
}

/// What a primary or middle press started.
#[derive(Debug, Clone)]
pub(crate) struct PressState {
    /// Button (true = primary).
    pub primary: bool,
    /// Link under the press, resolved.
    pub link: Option<(NodeId, String)>,
    /// Element under the press.
    pub target: Option<NodeId>,
    /// Click count of the press.
    pub clicks: u8,
    /// The pointer moved far enough to be a drag.
    pub dragged: bool,
    /// Press position, 1/64 px document space.
    pub x: i32,
    pub y: i32,
}

/// All interaction state of one page.
#[derive(Debug, Default)]
pub struct InteractState {
    pub(crate) selection: selection::SelectionState,
    pub(crate) find: find::FindState,
    pub(crate) forms: forms::FormsState,
    pub(crate) layout: index::LayoutIndex,
    pub(crate) dom_order: index::DomOrder,
    /// Focused element.
    pub(crate) focus: Option<NodeId>,
    /// Hovered element (innermost).
    pub(crate) hover: Option<NodeId>,
    /// Pressed element.
    pub(crate) active: Option<NodeId>,
    /// The state handed to the cascade.
    pub(crate) css_state: ElementState,
    pub(crate) pointer: PointerState,
    /// Document URL (base for links and form actions).
    pub(crate) url: Option<patina_url::Url>,
    /// Document encoding (form submission).
    pub(crate) encoding: Option<&'static Encoding>,
    /// Last root scroll offset seen by `handle_input`, CSS px.
    pub(crate) scroll_y: i32,
    /// Bumped by every restyle; part of the layout key.
    pub(crate) epoch: u64,
}

/// Elements whose subtree is never rendered as text.
pub(crate) fn is_hidden_element(n: NodeRef<'_>) -> bool {
    use patina_common::atoms;
    n.namespace() == patina_dom::Namespace::Html
        && [
            atoms::HEAD,
            atoms::SCRIPT,
            atoms::STYLE,
            atoms::TEMPLATE,
            atoms::TITLE,
            atoms::NOSCRIPT,
        ]
        .contains(&n.name())
}

/// The nearest element at or above `node` (a text node's parent).
pub(crate) fn element_of(doc: &Document, node: NodeId) -> Option<NodeRef<'_>> {
    let mut n = doc.get(node)?;
    let mut steps = 0;
    while n.kind() != NodeKind::Element {
        n = n.parent()?;
        steps += 1;
        if steps > 4096 {
            return None;
        }
    }
    Some(n)
}

/// Ancestors of `node` (inclusive), at most 4,096.
pub(crate) fn ancestors(doc: &Document, node: NodeId) -> impl Iterator<Item = NodeRef<'_>> {
    let mut cur = doc.get(node);
    let mut steps = 0;
    std::iter::from_fn(move || {
        let n = cur?;
        steps += 1;
        cur = if steps >= 4096 { None } else { n.parent() };
        Some(n)
    })
}

impl Page {
    /// Set the document's URL: the base for links and form actions (`<base href>` is applied
    /// on top). Pages without a URL resolve only absolute links.
    pub fn set_url(&mut self, url: &str) {
        self.interact.url = patina_url::Url::parse(url).ok();
    }

    /// Set the document's character encoding (forms submit in it). [`Page::load_bytes`] sets
    /// it from the decoder; other pages are UTF-8.
    pub fn set_document_encoding(&mut self, encoding: &'static Encoding) {
        self.interact.encoding = Some(encoding);
    }

    /// The document's encoding (UTF-8 unless set).
    pub(crate) fn document_encoding(&self) -> &'static Encoding {
        self.interact.encoding.unwrap_or(&patina_encoding::UTF_8)
    }

    /// The base URL: the first `<base href>` resolved against the document URL, else the
    /// document URL.
    pub(crate) fn base_url(&self) -> Option<patina_url::Url> {
        let doc_url = self.interact.url.as_ref();
        let root = self.doc.get(self.doc.root())?;
        let base = root
            .descendants()
            .find(|n| {
                n.is_html(patina_common::atoms::BASE)
                    && n.attr(patina_common::atoms::HREF).is_some()
            })
            .and_then(|n| n.attr(patina_common::atoms::HREF));
        match (base, doc_url) {
            (Some(href), Some(u)) => u.join(href.trim()).ok().or_else(|| Some(u.clone())),
            (Some(href), None) => patina_url::Url::parse(href.trim()).ok(),
            (None, u) => u.cloned(),
        }
    }

    /// Resolve `href` against the base URL.
    pub(crate) fn resolve_url(&self, href: &str) -> Option<String> {
        let href = href.trim_matches(|c: char| c.is_ascii_whitespace());
        let url = match self.base_url() {
            Some(b) => b.join(href).ok()?,
            None => patina_url::Url::parse(href).ok()?,
        };
        let s = url.as_str();
        (s.len() <= patina_ipc::renderer::MAX_URL).then(|| s.to_owned())
    }

    /// The layout key of the current fragment tree.
    pub(crate) fn layout_key(&self) -> index::LayoutKey {
        let t = self.tree.tree();
        (
            t.fragments.as_ptr() as usize,
            t.fragments.len(),
            t.content_height,
            self.viewport.width,
            self.interact.epoch,
        )
    }

    /// Rebuild the layout and DOM indexes if they are stale.
    pub(crate) fn refresh_indexes(&mut self) {
        let key = self.layout_key();
        if self.interact.layout.key != Some(key) {
            self.interact.layout =
                index::LayoutIndex::build(self.tree.tree(), &self.fonts, &self.doc, key);
        }
        self.interact.dom_order.refresh(&self.doc);
    }

    /// Whether the layout index matches the current layout.
    pub(crate) fn indexes_fresh(&self) -> bool {
        self.interact.layout.key == Some(self.layout_key())
            && self.interact.dom_order.version == Some(self.doc.version())
    }

    /// Hand the current hover/active/focus/checked state to the cascade and restyle when a
    /// sheet uses a pseudo-class whose state changed (`changed`: bits of
    /// `patina_css::dynamic`).
    pub(crate) fn update_css_state(&mut self, changed: u8) {
        let doc = &self.doc;
        let st = &mut self.interact.css_state;
        st.set_hover(doc, self.interact.hover);
        st.set_active(doc, self.interact.active);
        let visible = self
            .interact
            .focus
            .is_some_and(|f| self.interact.forms.focus_visible || forms::is_text_control(doc, f));
        st.set_focus(doc, self.interact.focus, visible);
        st.clear_checked();
        for (node, checked) in self.interact.forms.checked_states(doc) {
            st.set_checked(node, checked);
        }
        if changed & self.engine.dynamic_pseudo_classes() != 0 {
            self.restyle();
        }
    }

    /// Restyle with the current element state and lay out again (full rebuild: incremental
    /// layout is WP-L4).
    pub(crate) fn restyle(&mut self) {
        self.styles = self
            .engine
            .style_document_with_state(&self.doc, Some(&self.interact.css_state));
        let (state, tree, shape) = crate::page::build_layout(
            &self.doc,
            &self.styles,
            &self.fonts,
            self.viewport,
            &self.limits,
        );
        self.state = state;
        self.tree = tree;
        self.interact.epoch = self.interact.epoch.wrapping_add(1);
        self.update_stats(shape);
    }
}
