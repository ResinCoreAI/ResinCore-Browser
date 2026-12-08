//! Hand-written implementations behind the generated bindings (phase-4 design §12.1). One
//! module per interface (or `[Impl=…]` module of a mixin); the generated glue has already
//! checked `this` and converted the arguments.
//!
//! WP-W0 implements the read side of the node tree, simple tree mutation, `Event` objects,
//! console, timers and animation-frame registration. WP-W1 adds event listeners and
//! dispatch, `location` (read), `navigator`, `performance` and the document's URL fields.
//! WP-W2 adds the rest of the tree API (`ParentNode`, `ChildNode`, cloning, selectors,
//! `innerHTML`), HTML element interfaces with form state, `classList`, inline `style`, UI
//! event interfaces, and scripts that script inserts.

#[macro_use]
mod reflect;

pub(crate) mod character_data;
pub(crate) mod child_node;
pub(crate) mod console;
pub(crate) mod css_style_declaration;
pub(crate) mod document;
pub(crate) mod document_type;
pub(crate) mod dom_token_list;
pub(crate) mod element;
pub(crate) mod event;
pub(crate) mod event_target;
pub(crate) mod forms;
pub(crate) mod html_element;
pub(crate) mod html_elements;
pub(crate) mod location;
pub(crate) mod navigator;
pub(crate) mod node;
pub(crate) mod parent_node;
pub(crate) mod performance;
pub(crate) mod text;
pub(crate) mod timers;
pub(crate) mod tree;
pub(crate) mod ui_events;
pub(crate) mod window;

// The generated glue names one module per interface.
pub(crate) use forms::{
    button as html_button_element, form as html_form_element, input as html_input_element,
    option as html_option_element, select as html_select_element,
    textarea as html_text_area_element,
};
pub(crate) use html_elements::{
    anchor as html_anchor_element, iframe as htmli_frame_element, image as html_image_element,
    label as html_label_element, link as html_link_element, meta as html_meta_element,
    script as html_script_element, style as html_style_element, template as html_template_element,
};
pub(crate) use ui_events::{
    custom_event, focus_event, input_event, keyboard_event, mouse_event, pointer_event, ui_event,
    wheel_event,
};

use resincore_dom::{Document, DomError, NodeId, NodeRef};
use resincore_script::vm::{Exception, Runtime};

use crate::state::WebState;

/// Run `f` on the realm's state.
pub(crate) fn with_state<R>(
    rt: &mut Runtime,
    f: impl FnOnce(&mut WebState) -> R,
) -> Result<R, Exception> {
    match rt.host_state_mut::<WebState>().map(f) {
        Some(r) => Ok(r),
        None => Err(rt.throw_type_error("this realm has no document")),
    }
}

/// Run `f` on the document.
pub(crate) fn with_doc<R>(
    rt: &mut Runtime,
    f: impl FnOnce(&Document) -> R,
) -> Result<R, Exception> {
    with_state(rt, |s| f(&s.document))
}

/// Run `f` on the node `n` (a `TypeError` if the node no longer exists).
pub(crate) fn with_node<R>(
    rt: &mut Runtime,
    n: NodeId,
    f: impl FnOnce(NodeRef<'_>) -> R,
) -> Result<R, Exception> {
    match with_doc(rt, |d| d.get(n).map(f))? {
        Some(r) => Ok(r),
        None => Err(rt.throw_type_error("the node no longer exists")),
    }
}

/// Run a DOM mutation; a refusal becomes a `TypeError` named after the DOMException.
pub(crate) fn mutate<R>(
    rt: &mut Runtime,
    f: impl FnOnce(&mut Document) -> Result<R, DomError>,
) -> Result<R, Exception> {
    match with_state(rt, |s| f(&mut s.document))? {
        Ok(r) => Ok(r),
        Err(e) => {
            let name = match e {
                DomError::HierarchyRequest => "HierarchyRequestError",
                DomError::StaleNode => "NotFoundError",
                DomError::WrongKind => "InvalidNodeTypeError",
                DomError::LimitExceeded => "QuotaExceededError",
            };
            Err(rt.throw_type_error(&format!("{name}: {e}")))
        }
    }
}
