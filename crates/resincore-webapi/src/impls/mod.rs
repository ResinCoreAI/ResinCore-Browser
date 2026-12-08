//! Hand-written implementations behind the generated bindings (phase-4 design §12.1). One
//! module per interface (or `[Impl=…]` module of a mixin); the generated glue has already
//! checked `this` and converted the arguments.
//!
//! WP-W0 implements the read side of the node tree, simple tree mutation, `Event` objects,
//! console, timers and animation-frame registration. WP-W1 adds event listeners and
//! dispatch, `location` (read), `navigator`, `performance` and the document's URL fields.

pub(crate) mod console;
pub(crate) mod document;
pub(crate) mod element;
pub(crate) mod event;
pub(crate) mod event_target;
pub(crate) mod location;
pub(crate) mod navigator;
pub(crate) mod node;
pub(crate) mod performance;
pub(crate) mod timers;
pub(crate) mod window;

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
