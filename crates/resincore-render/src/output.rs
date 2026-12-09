//! What a page asks of its host after input or a resource (phase-3 design §4.1, §8). Shared by
//! WP-IX, WP-IM and WP-BR; fixed in P0.

use resincore_ipc::types::{CursorKind, Disposition, NavMethod, ReqId, ResourceKind};

use crate::page::PxRect;

/// One request from the page to its host. The host turns these into IPC messages
/// (`FromRenderer`) in `host.rs`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum PageOutput {
    /// Repaint this part of the viewport.
    Redraw(PxRect),
    /// The user submitted form `form` (with `submitter`) on a page with script: the host fires
    /// a cancelable `submit` event first, then calls [`crate::Page::submit_form`] unless it was
    /// cancelled (phase-4 WP-W3).
    Submit {
        /// The form.
        form: resincore_dom::NodeId,
        /// The submit button, if any.
        submitter: Option<resincore_dom::NodeId>,
    },
    /// Navigate (link click, form submission). `url` is absolute and unvalidated.
    Navigate {
        /// Target URL.
        url: String,
        /// Method.
        method: NavMethod,
        /// Form body for POST.
        body: Option<Vec<u8>>,
        /// Where to open it.
        disposition: Disposition,
        /// Caused by a user gesture.
        user_gesture: bool,
    },
    /// Load a subresource; the answer comes back through `Page::resource_arrived`.
    RequestResource {
        /// Request id chosen by the page.
        req: ReqId,
        /// Absolute URL.
        url: String,
        /// What it is for.
        kind: ResourceKind,
    },
    /// Show this cursor.
    Cursor(CursorKind),
    /// The document title changed.
    Title(String),
    /// Caret of the focused control moved (for the IME window), viewport px.
    ImeCaret(Option<PxRect>),
    /// Find-in-page result.
    FindResult {
        /// Number of matches.
        matches: u32,
        /// 1-based current match, 0 if none.
        current: u32,
    },
    /// Form contents changed (the host may snapshot `Page::form_state`).
    FormStateChanged,
    /// Scroll the root scroller to this offset (CSS px), e.g. to reveal a find match.
    ScrollTo(i32),
}

/// What is under a point (design §8).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct HitResult {
    /// Index of the DOM node hit (`resincore_dom::NodeId` as `u32`), if any.
    pub node: Option<u32>,
    /// Byte offset into the hit text node, if the point is over text.
    pub text_offset: Option<usize>,
    /// Absolute URL of the enclosing link, if any.
    pub link: Option<String>,
    /// Cursor for this point.
    pub cursor: CursorKind,
}
