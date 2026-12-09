//! [`HostHooks`]: what a realm needs from its embedder (phase-4 design §2, §10). The
//! renderer implements it in WP-W1; tests use [`NullHooks`] or their own fakes.
//!
//! The realm owns no clock and no queue of its own: time comes from [`HostHooks::now`]
//! (for the renderer, the same animation clock that drives CSS animations, so
//! `requestAnimationFrame` and `performance.now()` agree with it), and everything that runs
//! later (timers, animation frames, tasks) is handed to the host, which calls back into the
//! realm (`WebRealm::fire_timer`, `WebRealm::run_animation_frame_callbacks`) from its event
//! loop.

use resincore_dom::{Document, NodeId};

/// Severity of a console message.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ConsoleLevel {
    /// `console.debug`
    Debug,
    /// `console.log`
    Log,
    /// `console.info`
    Info,
    /// `console.warn`
    Warn,
    /// `console.error` and failed `console.assert`
    Error,
}

/// A timer created by `setTimeout`/`setInterval` (the id scripts see).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct TimerId(pub i32);

/// A task the realm asks the host to run later ([`HostHooks::queue_task`]).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct TaskId(pub u64);

/// The task source of a queued task (HTML §8.1.7.4; the event loop orders by source).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TaskSource {
    /// DOM manipulation (e.g. `DOMContentLoaded`).
    DomManipulation,
    /// User interaction (input events).
    UserInteraction,
    /// Networking (`fetch`, script loads).
    Networking,
    /// Posted messages (`MessageChannel`, `postMessage`).
    PostedMessage,
    /// History traversal.
    HistoryTraversal,
}

/// A module the realm needs loaded (`import`, `<script type=module>`, phase-4 design §11).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ModuleRequest {
    /// Identifies the request when the host delivers the source.
    pub id: u64,
    /// The module's URL (its specifier resolved against the importer); deliver the source
    /// with `WebRealm::provide_module` under this key.
    pub specifier: String,
    /// The URL of the document.
    pub referrer: String,
}

/// Why a module load could not start.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ModuleLoadError {
    /// This host does not load modules.
    Unsupported,
    /// The specifier does not resolve to a URL.
    BadSpecifier,
}

/// `fetch()`/`XMLHttpRequest` mode (Fetch §2.2.5).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FetchMode {
    /// `cors` (the default for `fetch`).
    Cors,
    /// `no-cors`: an opaque response for cross-origin URLs.
    NoCors,
    /// `same-origin`: a cross-origin URL fails.
    SameOrigin,
}

/// `fetch()` credentials mode (Fetch §2.2.5).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FetchCredentials {
    /// `omit`.
    Omit,
    /// `same-origin` (the default).
    SameOrigin,
    /// `include`.
    Include,
}

/// A request from `fetch()` or `XMLHttpRequest` for the host to perform.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FetchRequest {
    /// Identifies the request when the host answers ([`crate::WebRealm::deliver_fetch`]).
    pub id: u32,
    /// Method, upper case for the standard ones.
    pub method: String,
    /// Absolute URL (resolved against the document's).
    pub url: String,
    /// Headers in order (names lower case).
    pub headers: Vec<(String, String)>,
    /// Body bytes.
    pub body: Option<Vec<u8>>,
    /// Request mode.
    pub mode: FetchMode,
    /// Credentials mode.
    pub credentials: FetchCredentials,
    /// `redirect: "follow"` (otherwise `error`/`manual`: a redirect fails the request).
    pub follow_redirects: bool,
}

/// The answer to a [`FetchRequest`].
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct FetchResponse {
    /// HTTP status (0 for an opaque response).
    pub status: u16,
    /// Reason phrase.
    pub status_text: String,
    /// Final URL after redirects.
    pub url: String,
    /// Response headers the page may see (names lower case).
    pub headers: Vec<(String, String)>,
    /// The body.
    pub body: Vec<u8>,
    /// A redirect was followed.
    pub redirected: bool,
    /// `opaque` (no-cors, cross-origin): status, headers and body are hidden.
    pub opaque: bool,
}

/// A change to `localStorage` or `sessionStorage` ([`HostHooks::storage_changed`]).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum StorageChange {
    /// `setItem`.
    Set {
        /// Key.
        key: String,
        /// New value.
        value: String,
    },
    /// `removeItem`.
    Remove(String),
    /// `clear()`.
    Clear,
}

/// The viewport as script sees it (`innerWidth`, `scrollY`, `matchMedia`, WP-W4).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ViewportInfo {
    /// Width in CSS px.
    pub width: f64,
    /// Height in CSS px.
    pub height: f64,
    /// Horizontal scroll offset of the document.
    pub scroll_x: f64,
    /// Vertical scroll offset of the document.
    pub scroll_y: f64,
    /// Device pixels per CSS px.
    pub device_pixel_ratio: f64,
    /// The user prefers reduced motion.
    pub reduced_motion: bool,
    /// The user's colour scheme (`prefers-color-scheme`).
    pub color_scheme: resincore_css::ColorScheme,
}

impl Default for ViewportInfo {
    fn default() -> Self {
        ViewportInfo {
            width: 1280.0,
            height: 800.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
            device_pixel_ratio: 1.0,
            reduced_motion: false,
            color_scheme: resincore_css::ColorScheme::Light,
        }
    }
}

/// A rectangle in CSS px.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct CssRect {
    /// Left.
    pub x: f64,
    /// Top.
    pub y: f64,
    /// Width.
    pub width: f64,
    /// Height.
    pub height: f64,
}

/// An element's geometry from an up-to-date layout ([`HostHooks::element_geometry`]).
#[derive(Clone, PartialEq, Debug, Default)]
pub struct ElementGeometry {
    /// Border boxes of the element's boxes (one per line piece of an inline), viewport
    /// coordinates. Empty when the element generates no box.
    pub rects: Vec<CssRect>,
    /// Used border widths: top, right, bottom, left.
    pub border: [f64; 4],
    /// Scroll offset (x, y) when the element is a scroll container.
    pub scroll: (f64, f64),
    /// Scroll size (`scrollWidth`, `scrollHeight`).
    pub scroll_size: (f64, f64),
    /// `offsetParent`.
    pub offset_parent: Option<NodeId>,
    /// Border-box origin relative to the padding edge of `offset_parent` (`offsetLeft`,
    /// `offsetTop`).
    pub offset: (f64, f64),
}

/// What a realm needs from its embedder.
///
/// Every method is called from inside script execution, so implementations must not call
/// back into the realm; they record the request and act on it from the event loop.
pub trait HostHooks: Send {
    /// Milliseconds since the document's time origin, from the host's clock (for the
    /// renderer: the animation clock). Monotonic.
    fn now(&self) -> f64;

    /// The document's time origin in milliseconds since the Unix epoch
    /// (`performance.timeOrigin`). The default is 0.
    fn time_origin(&self) -> f64 {
        0.0
    }

    /// A console message, already formatted.
    fn console(&mut self, level: ConsoleLevel, message: &str);

    /// Run timer `id` after `delay_ms` (and every `delay_ms` after that if `repeat`), by
    /// calling `WebRealm::fire_timer` from a timer task. Clamping (nesting, background
    /// tabs) is the host's job.
    fn set_timer(&mut self, id: TimerId, delay_ms: u32, repeat: bool);

    /// Forget timer `id` (cleared, or a one-shot timer that has fired).
    fn clear_timer(&mut self, id: TimerId);

    /// Animation-frame callbacks are waiting: at the next rendering opportunity, call
    /// `WebRealm::run_animation_frame_callbacks` with the frame's time.
    fn request_animation_frame(&mut self);

    /// Run task `task` later, ordered with other tasks of `source`.
    fn queue_task(&mut self, source: TaskSource, task: TaskId);

    /// Start loading a module. The default refuses (no module support).
    fn load_module(&mut self, request: &ModuleRequest) -> Result<(), ModuleLoadError> {
        let _ = request;
        Err(ModuleLoadError::Unsupported)
    }

    /// Start `request`; answer later with `WebRealm::deliver_fetch` or
    /// `WebRealm::fail_fetch`. `false` refuses it (the default: no network), and the
    /// promise rejects with a network error.
    fn fetch(&mut self, request: &FetchRequest) -> bool {
        let _ = request;
        false
    }

    /// Request `id` was aborted: its answer is no longer wanted.
    fn abort_fetch(&mut self, id: u32) {
        let _ = id;
    }

    /// `document.cookie`: the document's cookies script may see (`name=value; …`).
    fn cookie(&mut self) -> String {
        String::new()
    }

    /// `document.cookie = value`: one `Set-Cookie`-style string for the host to store.
    fn set_cookie(&mut self, value: &str) {
        let _ = value;
    }

    /// The items of the origin's `localStorage` (`session`: `sessionStorage`) when script
    /// first touches it.
    fn storage(&mut self, session: bool) -> Vec<(String, String)> {
        let _ = session;
        Vec::new()
    }

    /// Script changed `localStorage` (`session`: `sessionStorage`): persist it.
    fn storage_changed(&mut self, session: bool, change: &StorageChange) {
        let _ = (session, change);
    }

    /// Navigate the document's browsing context to `url` (`location.assign`, `href =`;
    /// `replace`: `location.replace`).
    fn navigate(&mut self, url: &str, replace: bool) {
        let _ = (url, replace);
    }

    /// `history.pushState`/`replaceState` changed the document's URL to `url` without a
    /// load (`replace`: the current history entry is changed, not a new one added).
    fn url_changed(&mut self, url: &str, replace: bool) {
        let _ = (url, replace);
    }

    /// `history.go(delta)` (`back()` is -1, `forward()` 1).
    fn history_go(&mut self, delta: i32) {
        let _ = delta;
    }

    /// The viewport (WP-W4). The default is a 1280 × 800 window that never scrolls.
    fn viewport(&self) -> ViewportInfo {
        ViewportInfo::default()
    }

    /// The geometry of `node` from a layout of `doc` as it is now (the host lays the document
    /// out again first if it changed). `None` if the host has no layout (nothing renders, or
    /// the document is still loading).
    fn element_geometry(&mut self, doc: &mut Document, node: NodeId) -> Option<ElementGeometry> {
        let _ = (doc, node);
        None
    }

    /// Computed values of `node` (`getComputedStyle`) as `(property, value)` pairs, from an
    /// up-to-date style of `doc`. Empty if the host has no styles.
    fn computed_style(&mut self, doc: &mut Document, node: NodeId) -> Vec<(String, String)> {
        let _ = (doc, node);
        Vec::new()
    }

    /// Scroll the document to (`x`, `y`) CSS px (`window.scrollTo`), or the scroll container
    /// `node` when given (`element.scrollTop = …`).
    fn scroll_to(&mut self, doc: &mut Document, node: Option<NodeId>, x: f64, y: f64) {
        let _ = (doc, node, x, y);
    }
}

/// Hooks that do nothing: the clock stands still at `time`, messages are dropped and
/// nothing scheduled ever runs. For tests and tools that only evaluate scripts.
#[derive(Clone, Copy, Debug, Default)]
pub struct NullHooks {
    /// What [`HostHooks::now`] returns.
    pub time: f64,
}

impl HostHooks for NullHooks {
    fn now(&self) -> f64 {
        self.time
    }
    fn console(&mut self, _level: ConsoleLevel, _message: &str) {}
    fn set_timer(&mut self, _id: TimerId, _delay_ms: u32, _repeat: bool) {}
    fn clear_timer(&mut self, _id: TimerId) {}
    fn request_animation_frame(&mut self) {}
    fn queue_task(&mut self, _source: TaskSource, _task: TaskId) {}
}
