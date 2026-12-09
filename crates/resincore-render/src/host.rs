//! The renderer side of the browser ↔ renderer contract (phase-3 design §4, WP-BR): turns
//! [`ToRenderer`] messages into [`Page`] calls and [`PageOutput`] into [`FromRenderer`], owns
//! the root scroll offset, the lifecycle state and the drawing of tiles.
//!
//! [`RendererHost`] is transport-free: it takes one message by value and returns the
//! messages to send back, so the same code runs behind an in-process link (wave A), the
//! encoded `Loopback` transport, and a real pipe (wave B). Shared memory (tile buffers, large
//! bodies) is reached only through [`HostMemory`], which wave A backs with process memory and
//! wave B with OS shared-memory sections.
//!
//! Loading (design §4.1, §4.3): `Navigate` starts a body; `BodyChunk`s are kept (at most
//! [`MAX_DOCUMENT_BYTES`]) until `BodyEnd`; then the document is parsed, every
//! `<link rel=stylesheet>` is asked for with `RequestResource`, and when all of them have
//! arrived or failed the page is laid out with them, `DidCommitNavigation` is sent and the
//! first `Frame` follows. Subresources the page itself asks for (images) travel the same way
//! under host-chosen request ids.
//!
//! Tiles (design §4.4): the visible part of the document is drawn into 256 × 256 tiles the
//! browser granted. The tile memory holds `Canvas` pixels (`0xAARRGGBB`, premultiplied, one
//! `u32` per pixel, little-endian when seen as bytes, 1,024 B per row). A tile sent in a
//! `Frame` is not written again until the browser lists it in `TilesReleased`.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use resincore_common::atoms;
use resincore_dom::{Document, NodeId, NodeKind};
use resincore_gfx::Canvas;
use resincore_html::{
    ByteInput, DocumentParser, ParseOptions, ParseStep, Preload, ScriptKind, preload_scan,
    script_kind,
};
use resincore_ipc::codec::{BoundedString, BoundedVec};
use resincore_ipc::renderer::{
    Bytes, FromRenderer, IpcUrl, MAX_FORM_BODY, MAX_FORM_STATE, MAX_TILES, MAX_TITLE,
    ResourceError, ResponseMeta, TileUpdate, ToRenderer,
};
use resincore_ipc::types::{
    BodyId, BuildId, EditCommand, InputEvent, IpcPoint, IpcRect, Key, Lifecycle, NamedKey, NavId,
    ReqId, ResourceKind, ShmId, TileId, WheelMode,
};
use resincore_url::Url;
use resincore_url::csp::PolicySet;
use resincore_webapi::{
    ConsoleLevel, DocumentInfo, EventTarget, FetchRequest, NavigatorInfo, ReadyState, StorageChange,
};

use crate::event_loop::{EventLoop, PageRequest};
use crate::media;
use crate::output::PageOutput;
use crate::page::{Page, Viewport};
use crate::sheets::{self, ResourceLoader};
use crate::{LoadOptions, MAX_SIDE};

/// Side of a tile in pixels (design §4.4).
pub const TILE_SIDE: u32 = 256;
/// Pixels in one tile.
pub const TILE_PIXELS: usize = (TILE_SIDE * TILE_SIDE) as usize;
/// Largest document body kept for parsing; the rest is dropped.
pub const MAX_DOCUMENT_BYTES: usize = 32 << 20;
/// Largest linked style sheet accepted.
pub const MAX_STYLESHEET_BYTES: usize = 4 << 20;
/// Rounds of starting script-inserted scripts per message (a script's `error` handler may
/// insert another).
const MAX_SCRIPT_ROUNDS: usize = 8;

mod dom_events;

/// Most subresource requests outstanding at once (style sheets and the page's own).
pub const MAX_OUTSTANDING: usize = 512;
/// Pixels scrolled per wheel line ([`WheelMode::Line`], one line = 64 units).
pub const LINE_PX: i64 = 18;
/// Largest external script kept (bytes; a larger one fails like a network error).
pub const MAX_SCRIPT_BYTES: usize = 16 << 20;
/// Most external scripts one document loads.
pub const MAX_SCRIPTS: usize = 512;

/// Host-owned state of a page: the root scroll offset and the lifecycle state.
#[derive(Debug, Default)]
pub struct HostState {
    lifecycle: Option<Lifecycle>,
    scroll_y: i32,
}

impl Page {
    /// Change the page's lifecycle state (design §16): recorded here; the host stops drawing
    /// tiles while the page is not [`Lifecycle::Active`].
    pub fn set_lifecycle(&mut self, lifecycle: Lifecycle) {
        self.host.lifecycle = Some(lifecycle);
    }

    /// The lifecycle state last set, if any.
    pub fn lifecycle(&self) -> Option<Lifecycle> {
        self.host.lifecycle
    }

    /// Drop what a frozen page can build again (phase-3 design §16.1): the shaping cache, the
    /// rasterizer's glyph cache and the decoded images (asked for again by the next
    /// [`Page::pending_resources`]). The document, styles and layout stay, so the page shows
    /// the same once it is drawn again.
    pub fn drop_caches(&mut self) {
        self.shapes.clear();
        self.raster.clear_glyph_cache();
        self.images.drop_decoded();
    }

    /// The root scroll offset (CSS px) the host keeps.
    pub fn root_scroll(&self) -> i32 {
        self.host.scroll_y
    }

    /// Largest root scroll offset for the current layout (CSS px).
    pub fn max_root_scroll(&self) -> i32 {
        let max = i64::from(self.content_height()) - i64::from(self.viewport().height);
        max.clamp(0, i64::from(i32::MAX)) as i32
    }

    /// Scroll the root scroller to `y` (clamped to the page); `true` if it moved.
    pub fn set_root_scroll(&mut self, y: i32) -> bool {
        let y = y.clamp(0, self.max_root_scroll());
        let moved = y != self.host.scroll_y;
        self.host.scroll_y = y;
        moved
    }
}

/// Shared memory as the renderer reaches it (design §4.4, §12.4). Wave A backs it with
/// process memory; wave B with OS shared-memory sections mapped into the renderer.
pub trait HostMemory {
    /// Copy one tile's [`TILE_PIXELS`] pixels into region `shm`; `false` if `shm` is not a
    /// tile region this renderer may write.
    fn write_tile(&self, shm: ShmId, pixels: &[u32]) -> bool;
    /// Take the bytes of a one-shot region the browser sent (a large body), at most `len`.
    fn take_bytes(&self, shm: ShmId, len: u32) -> Option<Vec<u8>>;
    /// Put `bytes` in a new one-shot region for the browser; `None` if there is no room.
    fn put_bytes(&self, bytes: &[u8]) -> Option<ShmId>;
    /// The busy count and stop flag the browser watches (phase-4 design §10.4); `None`:
    /// nobody watches.
    fn script_watch(&self) -> Option<std::sync::Arc<crate::watch::ScriptWatch>> {
        None
    }
}

/// Memory with no regions: tiles cannot be written and large bodies are lost.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoMemory;

impl HostMemory for NoMemory {
    fn write_tile(&self, _shm: ShmId, _pixels: &[u32]) -> bool {
        false
    }
    fn take_bytes(&self, _shm: ShmId, _len: u32) -> Option<Vec<u8>> {
        None
    }
    fn put_bytes(&self, _bytes: &[u8]) -> Option<ShmId> {
        None
    }
}

/// Counters of one host, for tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HostStats {
    /// Messages handled.
    pub messages: u64,
    /// `Input` messages passed to the page.
    pub inputs: u64,
    /// Navigations committed.
    pub commits: u64,
    /// Frames sent.
    pub frames: u64,
    /// Tiles drawn.
    pub tiles_drawn: u64,
    /// Times the page was frozen and its caches dropped.
    pub freezes: u64,
}

/// What a host-chosen request id stands for.
#[derive(Clone, Copy, Debug)]
enum Pending {
    /// Style sheet `index` of navigation `nav`.
    Sheet { nav: NavId, index: usize },
    /// A request of the page, under the page's own id.
    Page(ReqId),
    /// External script `index` of navigation `nav` (WP-W1); `module`: a module script or an
    /// import, which needs a JavaScript MIME type.
    Script {
        nav: NavId,
        index: usize,
        module: bool,
    },
    /// `fetch()` `id` of the realm of navigation `nav` (WP-W3).
    Fetch { nav: NavId, id: u32 },
}

/// How a fetched script runs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FetchKind {
    /// A classic script.
    Classic,
    /// A `<script type=module>` (WP-W4): evaluated as the root of a module graph.
    Module,
    /// A module another module imports: delivered to the realm's module map.
    Import,
}

/// An external script being fetched (or an inline module waiting for its turn).
#[derive(Debug)]
struct ScriptFetch {
    url: String,
    kind: FetchKind,
    /// The source once it arrived (taken when it runs).
    text: Option<String>,
    done: bool,
    /// A `<script>` element uses it (a preload nobody used yet is unclaimed).
    claimed: bool,
    /// The script element (for `currentScript` and its `load`/`error` events).
    element: Option<NodeId>,
}

/// The scripts of one navigation and its event loop (phase-4 design §10, WP-W1).
struct Scripting {
    nav: NavId,
    base: Option<Url>,
    js: EventLoop,
    fetches: Vec<ScriptFetch>,
    /// The parser waits for this script.
    blocking: Option<usize>,
    /// `defer` scripts, run in order after parsing.
    deferred: VecDeque<usize>,
    /// `async` scripts, run as they arrive.
    asyncs: Vec<usize>,
    /// Scripts that script inserted, run as they arrive (WP-W2).
    dynamic: Vec<usize>,
    /// `DOMContentLoaded` was fired.
    dcl: bool,
    /// `load` was fired.
    loaded: bool,
}

impl Scripting {
    fn new(nav: NavId, meta: &ResponseMeta) -> Scripting {
        let url = meta.url.as_str();
        let mut js = EventLoop::new(DocumentInfo {
            url: url.to_owned(),
            charset: "UTF-8".into(),
            content_type: if meta.mime.as_str().is_empty() {
                "text/html".into()
            } else {
                meta.mime.as_str().to_owned()
            },
        });
        js.set_navigator(navigator_info());
        Scripting {
            nav,
            base: Url::parse(url).ok(),
            js,
            fetches: Vec::new(),
            blocking: None,
            deferred: VecDeque::new(),
            asyncs: Vec::new(),
            dynamic: Vec::new(),
            dcl: false,
            loaded: false,
        }
    }

    /// Run fetched script `index` (a failed fetch runs nothing), then fire `load` or
    /// `error` at its element.
    fn run_fetched(&mut self, doc: &mut Document, index: usize) {
        let Some(f) = self.fetches.get_mut(index) else {
            return;
        };
        let text = f.text.take();
        let element = f.element;
        let ok = text.is_some();
        match (f.kind, text, element) {
            (FetchKind::Import, t, _) => {
                let url = f.url.clone();
                self.js.provide_module(doc, &url, t.as_deref());
                return;
            }
            (FetchKind::Module, Some(t), _) => {
                let url = f.url.clone();
                self.js.run_module(doc, &url, &t);
            }
            (FetchKind::Classic, Some(t), Some(e)) => self.js.run_script_element(doc, &t, e),
            (FetchKind::Classic, Some(t), None) => self.js.run_script(doc, &t),
            (_, None, _) => {}
        }
        if let Some(e) = element {
            let ty = if ok { "load" } else { "error" };
            self.js
                .fire_event(doc, EventTarget::Node(e), ty, false, false);
        }
    }

    /// Run the script-inserted scripts that arrived.
    fn run_dynamic(&mut self, doc: &mut Document) {
        let fetches = &self.fetches;
        let (ready, waiting): (Vec<usize>, Vec<usize>) = self
            .dynamic
            .iter()
            .partition(|&&i| fetches.get(i).is_none_or(|f| f.done));
        self.dynamic = waiting;
        for i in ready {
            self.run_fetched(doc, i);
        }
    }

    /// Run the `async` scripts that arrived.
    fn run_asyncs(&mut self, doc: &mut Document) {
        let fetches = &self.fetches;
        let (ready, waiting): (Vec<usize>, Vec<usize>) = self
            .asyncs
            .iter()
            .partition(|&&i| fetches.get(i).is_none_or(|f| f.done));
        self.asyncs = waiting;
        for i in ready {
            self.run_fetched(doc, i);
        }
    }
}

/// A JavaScript MIME type essence (MIME Sniffing §4.6).
fn is_javascript_mime(m: &str) -> bool {
    matches!(
        m,
        "application/ecmascript"
            | "application/javascript"
            | "application/x-ecmascript"
            | "application/x-javascript"
            | "text/ecmascript"
            | "text/javascript"
            | "text/javascript1.0"
            | "text/javascript1.1"
            | "text/javascript1.2"
            | "text/javascript1.3"
            | "text/javascript1.4"
            | "text/javascript1.5"
            | "text/jscript"
            | "text/livescript"
            | "text/x-ecmascript"
            | "text/x-javascript"
    )
}

/// What `navigator` reports in this renderer.
fn navigator_info() -> NavigatorInfo {
    let platform = if cfg!(target_os = "windows") {
        "Win32"
    } else if cfg!(target_os = "macos") {
        "MacIntel"
    } else {
        "Linux x86_64"
    };
    NavigatorInfo {
        platform: platform.into(),
        hardware_concurrency: std::thread::available_parallelism()
            .map_or(1, |n| u32::try_from(n.get()).unwrap_or(1).min(64)),
        ..NavigatorInfo::default()
    }
}

/// `href` against `base`, if it is a URL this renderer may ask for.
fn resolve(base: Option<&Url>, href: &str) -> Option<Url> {
    base.and_then(|u| u.join(href).ok())
        .filter(|u| matches!(u.scheme(), "http" | "https" | "file") && u.as_str().len() <= 8192)
}

/// A linked style sheet being loaded.
#[derive(Debug)]
struct Sheet {
    href: String,
    text: Option<String>,
    done: bool,
}

/// A navigation between `Navigate` and the commit.
struct Loading {
    nav: NavId,
    meta: ResponseMeta,
    body: BodyId,
    bytes: Vec<u8>,
    /// The parse, from `BodyEnd` until it finishes (it pauses at scripts).
    parser: Option<DocumentParser>,
    /// The parsed document.
    doc: Option<Document>,
    sheets: Vec<Sheet>,
    js: Scripting,
    /// The body of an image document, given to the page at commit (it is the page's image).
    image: Option<Vec<u8>>,
}

/// The scripting state and the document of a navigation that is loading.
fn loading_parts(l: &mut Loading) -> Option<(&mut Scripting, &mut Document)> {
    let doc = match (l.parser.as_mut(), l.doc.as_mut()) {
        (Some(p), _) => p.document_mut(),
        (None, Some(d)) => d,
        (None, None) => return None,
    };
    Some((&mut l.js, doc))
}

/// Records the `href` of every linked style sheet [`sheets::collect`] asks for.
#[derive(Default)]
struct Recorder(RefCell<Vec<String>>);

impl ResourceLoader for Recorder {
    fn stylesheet(&self, href: &str) -> Option<String> {
        let mut v = self.0.borrow_mut();
        if v.len() < sheets::MAX_SHEETS && !v.iter().any(|h| h == href) {
            v.push(href.to_owned());
        }
        None
    }
}

/// Serves the style sheets a navigation loaded, by `href` as written.
struct Loaded<'a>(&'a [Sheet]);

impl ResourceLoader for Loaded<'_> {
    fn stylesheet(&self, href: &str) -> Option<String> {
        self.0
            .iter()
            .find(|s| s.href == href)
            .and_then(|s| s.text.clone())
    }
}

/// The renderer role of one channel: a page, its tiles and its loads.
pub struct RendererHost {
    build: BuildId,
    shut_down: bool,
    viewport: Viewport,
    page: Option<Page>,
    /// Address of the committed page.
    url: Option<Url>,
    loading: Option<Loading>,
    granted: BTreeMap<TileId, ShmId>,
    free: BTreeSet<TileId>,
    /// Tiles the browser holds, by document position (px), with the content epoch they
    /// were drawn in.
    shown: BTreeMap<(i32, i32), (TileId, u64)>,
    /// Bumped whenever the page's pixels change: tiles of older epochs are stale.
    epoch: u64,
    /// The next frame's damage is the whole viewport.
    full_damage: bool,
    /// Root scroll offset of the last frame drawn (fixed and sticky boxes depend on it).
    painted_scroll: i32,
    /// Lifecycle state the browser set (applied to each committed page).
    lifecycle: Lifecycle,
    /// A frame is owed (scroll moved, tiles missing for lack of free buffers).
    frame_owed: bool,
    /// A placeholder document for the page while script holds its document (WP-W4).
    spare_doc: Option<Document>,
    /// The last `Animating` value sent (css-animations design §4; ADR 0027).
    animating: bool,
    next_req: u32,
    requests: BTreeMap<ReqId, Pending>,
    stats: HostStats,
    /// The committed page's scripts and event loop.
    js: Option<Scripting>,
    /// The timer wake last reported with `WakeAfter` (which loop, due time), ADR 0028.
    wake_sent: Option<(bool, u64)>,
    /// The title last sent.
    title: String,
    /// What scripted input remembers between events (hover, press, focus value).
    dom: dom_events::DomInput,
    /// Status and headers of fetches whose body has not arrived (`FetchHead`).
    fetch_heads: BTreeMap<ReqId, resincore_webapi::FetchResponse>,
    /// The user's colour scheme (`ColorScheme` from the browser; applied to each page).
    color_scheme: resincore_css::ColorScheme,
    /// Committed pages match `prefers-reduced-motion: reduce` (the embedder's choice, as
    /// `RESINCORE_REDUCED_MOTION=1` is).
    reduced_motion: bool,
}

impl std::fmt::Debug for RendererHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RendererHost")
            .field("viewport", &self.viewport)
            .field("url", &self.url.as_ref().map(Url::as_str))
            .field("stats", &self.stats)
            .finish()
    }
}

impl RendererHost {
    /// A host that answers `Hello` with `build`.
    pub fn new(build: BuildId) -> RendererHost {
        RendererHost {
            build,
            shut_down: false,
            viewport: Viewport::new(
                crate::DEFAULT_VIEWPORT.width,
                crate::DEFAULT_VIEWPORT.height,
            ),
            page: None,
            url: None,
            loading: None,
            granted: BTreeMap::new(),
            free: BTreeSet::new(),
            shown: BTreeMap::new(),
            epoch: 0,
            full_damage: true,
            painted_scroll: 0,
            lifecycle: Lifecycle::Active,
            frame_owed: false,
            spare_doc: None,
            animating: false,
            next_req: 1,
            requests: BTreeMap::new(),
            stats: HostStats::default(),
            js: None,
            wake_sent: None,
            title: String::new(),
            dom: dom_events::DomInput::default(),
            fetch_heads: BTreeMap::new(),
            color_scheme: resincore_css::ColorScheme::Light,
            reduced_motion: false,
        }
    }

    /// The colour scheme the browser last sent (`ToRenderer::ColorScheme`).
    pub fn color_scheme(&self) -> resincore_css::ColorScheme {
        self.color_scheme
    }

    /// Make this page and every page committed later match `prefers-reduced-motion:
    /// reduce` (`resincore render --reduced-motion`).
    pub fn set_reduced_motion(&mut self, reduce: bool) {
        self.reduced_motion = reduce;
        let (motion, scheme) = (self.reduces_motion(), self.color_scheme);
        if let Some(s) = self.js.as_mut() {
            s.js.set_media_prefs(motion, scheme);
        }
        if let Some(l) = self.loading.as_mut() {
            l.js.js.set_media_prefs(motion, scheme);
        }
        if let Some(p) = self.page.as_mut() {
            p.set_reduced_motion(reduce);
            self.invalidate();
        }
    }

    /// Whether pages match `prefers-reduced-motion: reduce`: the embedder's choice
    /// ([`RendererHost::set_reduced_motion`]) or `RESINCORE_REDUCED_MOTION=1` (reading the
    /// OS setting is follow-up work; css-animations design §7).
    fn reduces_motion(&self) -> bool {
        self.reduced_motion
            || std::env::var_os("RESINCORE_REDUCED_MOTION").is_some_and(|v| v == "1")
    }

    /// The committed page, mutably (an embedder in this process that draws it itself, as
    /// `resincore render --scripts` does). Only between messages: script never holds it then.
    pub fn page_mut(&mut self) -> Option<&mut Page> {
        self.page.as_mut()
    }

    /// Whether the committed page's `load` event has fired.
    pub fn load_fired(&self) -> bool {
        self.page.is_some() && self.js.as_ref().is_some_and(|s| s.loaded)
    }

    /// The committed page's event loop (it has a realm only if a script ran).
    pub fn event_loop(&mut self) -> Option<&mut EventLoop> {
        self.js.as_mut().map(|s| &mut s.js)
    }

    /// The committed page, if any.
    pub fn page(&self) -> Option<&Page> {
        self.page.as_ref()
    }

    /// Address of the committed page.
    pub fn url(&self) -> Option<&str> {
        self.url.as_ref().map(Url::as_str)
    }

    /// Counters.
    pub fn stats(&self) -> HostStats {
        self.stats
    }

    /// Whether `Shutdown` arrived.
    pub fn is_shut_down(&self) -> bool {
        self.shut_down
    }

    /// Handle one message; returns the messages for the browser, in order.
    pub fn handle(&mut self, msg: ToRenderer, mem: &dyn HostMemory) -> Vec<FromRenderer> {
        let Some(watch) = mem.script_watch() else {
            return self.handle_message(msg, mem);
        };
        // Realms stop at their next safepoint once the user presses "stop script".
        let flag = watch.stop_flag();
        if let Some(l) = self.loading.as_mut() {
            l.js.js.set_kill_switch(flag.clone());
        }
        if let Some(s) = self.js.as_mut() {
            s.js.set_kill_switch(flag);
        }
        watch.begin();
        let out = self.handle_message(msg, mem);
        if watch.take_stop() {
            // Script stays off for this page until it is loaded again.
            if let Some(l) = self.loading.as_mut() {
                l.js.js.stop_scripts();
            }
            if let Some(s) = self.js.as_mut() {
                s.js.stop_scripts();
            }
        }
        watch.end();
        out
    }

    fn handle_message(&mut self, msg: ToRenderer, mem: &dyn HostMemory) -> Vec<FromRenderer> {
        let mut out = Vec::new();
        if self.shut_down {
            return out;
        }
        self.stats.messages += 1;
        let mut begin_frame = false;
        match msg {
            ToRenderer::Hello { .. } => out.push(FromRenderer::Ready { build: self.build }),
            ToRenderer::GrantTiles(list) => {
                for &(tile, shm) in list.as_slice() {
                    if self.granted.len() >= MAX_TILES || self.granted.contains_key(&tile) {
                        continue;
                    }
                    self.granted.insert(tile, shm);
                    self.free.insert(tile);
                }
                self.frame_owed = true;
            }
            ToRenderer::TilesReleased(list) => {
                for &tile in list.as_slice() {
                    if self.granted.contains_key(&tile) {
                        self.free.insert(tile);
                        self.shown.retain(|_, (t, _)| *t != tile);
                    }
                }
            }
            ToRenderer::Navigate { nav, meta, body } => {
                let mut js = Scripting::new(nav, &meta);
                js.js
                    .set_viewport(self.viewport.width, self.viewport.height);
                js.js
                    .set_media_prefs(self.reduces_motion(), self.color_scheme);
                js.js.set_background(self.lifecycle != Lifecycle::Active);
                self.loading = Some(Loading {
                    nav,
                    meta,
                    body,
                    bytes: Vec::new(),
                    parser: None,
                    doc: None,
                    sheets: Vec::new(),
                    js,
                    image: None,
                });
            }
            ToRenderer::BodyChunk { body, bytes } => {
                let data = match bytes {
                    Bytes::Inline(v) => Some(v.into_vec()),
                    Bytes::Shared { shm, len } => mem.take_bytes(shm, len),
                };
                if let (Some(l), Some(data)) = (self.loading.as_mut(), data) {
                    if l.body == body && l.doc.is_none() && l.parser.is_none() {
                        let room = MAX_DOCUMENT_BYTES.saturating_sub(l.bytes.len());
                        l.bytes.extend_from_slice(&data[..data.len().min(room)]);
                    }
                }
            }
            ToRenderer::BodyEnd { body } => {
                if self
                    .loading
                    .as_ref()
                    .is_some_and(|l| l.body == body && l.doc.is_none() && l.parser.is_none())
                {
                    self.parse_and_request(&mut out);
                }
            }
            ToRenderer::ResourceData { req, bytes, meta } => {
                let data = match bytes {
                    Bytes::Inline(v) => Some(v.into_vec()),
                    Bytes::Shared { shm, len } => mem.take_bytes(shm, len),
                };
                if let Some(Pending::Fetch { nav, id }) = self.requests.get(&req).copied() {
                    self.requests.remove(&req);
                    let head = self.fetch_heads.remove(&req);
                    let answer = head.zip(data).map(|(mut r, body)| {
                        r.url = meta.url.as_str().to_owned();
                        r.body = body;
                        r
                    });
                    self.fetch_answer(nav, id, answer, &mut out);
                    return self.finish_handle(false, mem, out);
                }
                // Fetch "should response to request be blocked due to its MIME type?" for
                // scripts (the network's ORB checks it too).
                let mime = meta.mime.as_str().to_ascii_lowercase();
                let not_script = ["image/", "audio/", "video/"]
                    .iter()
                    .any(|p| mime.starts_with(p))
                    || mime == "text/csv";
                let blocked = match self.requests.get(&req) {
                    // HTML "fetch a single module script": anything but a JavaScript MIME
                    // type fails.
                    Some(Pending::Script { module: true, .. }) => !is_javascript_mime(&mime),
                    Some(Pending::Script { .. }) => not_script,
                    _ => false,
                };
                let result = data.filter(|_| !blocked).ok_or(if blocked {
                    ResourceError::Blocked
                } else {
                    ResourceError::Network
                });
                self.resource(req, result, &mut out);
            }
            ToRenderer::ResourceFailed { req, error } => {
                if let Some(Pending::Fetch { nav, id }) = self.requests.get(&req).copied() {
                    self.requests.remove(&req);
                    self.fetch_heads.remove(&req);
                    self.fetch_answer(nav, id, None, &mut out);
                } else {
                    self.resource(req, Err(error), &mut out);
                }
            }
            ToRenderer::FetchHead {
                req,
                status,
                status_text,
                headers,
                redirected,
                opaque,
            } => {
                if matches!(self.requests.get(&req), Some(Pending::Fetch { .. })) {
                    let head = resincore_webapi::FetchResponse {
                        status,
                        status_text: status_text.as_str().to_owned(),
                        headers: headers
                            .as_slice()
                            .iter()
                            .map(|(k, v)| (k.as_str().to_owned(), v.as_str().to_owned()))
                            .collect(),
                        redirected,
                        opaque,
                        ..Default::default()
                    };
                    self.fetch_heads.insert(req, head);
                }
            }
            ToRenderer::Cookies(cookies) => {
                if let Some(js) = self.newest_loop() {
                    js.set_cookies(cookies.as_str());
                }
            }
            ToRenderer::Storage { session, items } => {
                let data = match items {
                    Bytes::Inline(v) => Some(v.into_vec()),
                    Bytes::Shared { shm, len } => mem.take_bytes(shm, len),
                };
                let items = data.and_then(|d| resincore_ipc::renderer::decode_storage(&d));
                if let (Some(js), Some(items)) = (self.newest_loop(), items) {
                    js.set_storage(session, items);
                }
            }
            ToRenderer::HistoryLength(n) => {
                if let Some(js) = self.newest_loop() {
                    js.set_history_length(n);
                }
            }
            ToRenderer::ContentSecurityPolicy(text) => {
                if let Some(js) = self.newest_loop() {
                    js.set_csp(PolicySet::parse([text.as_str()]));
                }
            }
            ToRenderer::ColorScheme { dark } => {
                let scheme = if dark {
                    resincore_css::ColorScheme::Dark
                } else {
                    resincore_css::ColorScheme::Light
                };
                if scheme != self.color_scheme {
                    self.color_scheme = scheme;
                    let motion = self.reduces_motion();
                    if let Some(s) = self.js.as_mut() {
                        s.js.set_media_prefs(motion, scheme);
                    }
                    if let Some(l) = self.loading.as_mut() {
                        l.js.js.set_media_prefs(motion, scheme);
                    }
                    // `@media (prefers-color-scheme)` rules are matched again; script sees
                    // the change in `matchMedia` at the next rendering update.
                    if let Some(p) = self.page.as_mut() {
                        p.set_color_scheme(scheme);
                        self.invalidate();
                    }
                }
            }
            ToRenderer::Resize { width, height, .. } => {
                let vp = Viewport::new(width, height);
                if vp != self.viewport {
                    self.viewport = vp;
                    if let Some(s) = self.js.as_mut() {
                        s.js.set_viewport(vp.width, vp.height);
                    }
                    if let Some(l) = self.loading.as_mut() {
                        l.js.js.set_viewport(vp.width, vp.height);
                    }
                    if let Some(p) = self.page.as_mut() {
                        p.resize(vp);
                        p.set_root_scroll(p.root_scroll());
                    }
                    self.invalidate();
                }
            }
            ToRenderer::Input(event) => {
                self.stats.inputs += 1;
                self.input(&event, &mut out);
            }
            ToRenderer::ScrollTo(p) => self.scroll_to(p.y.div_euclid(64)),
            ToRenderer::SetLifecycle(state) => self.set_lifecycle(state, &mut out),
            ToRenderer::Find { text, options } => {
                if let Some(p) = self.page.as_mut() {
                    let outputs = p.find(text.as_str(), options);
                    self.outputs(outputs, &mut out);
                }
            }
            ToRenderer::Edit(cmd) => {
                let before = self.control_snapshot(false);
                if let Some(p) = self.page.as_mut() {
                    let outputs = p.edit(&cmd);
                    let copy = matches!(cmd, EditCommand::Copy | EditCommand::Cut);
                    let text = copy.then(|| p.selection_text());
                    self.outputs(outputs, &mut out);
                    if let Some(text) = text {
                        out.push(FromRenderer::SelectionText(to_bytes(text.as_bytes(), mem)));
                    }
                }
                let kind = match cmd {
                    EditCommand::Paste(_) => "insertFromPaste",
                    EditCommand::Cut => "deleteByCut",
                    EditCommand::Undo => "historyUndo",
                    EditCommand::Redo => "historyRedo",
                    _ => "insertText",
                };
                self.after_input(before, kind, None, &mut out);
            }
            ToRenderer::ImeSetComposition { text, cursor } => {
                if let Some(p) = self.page.as_mut() {
                    let outputs = p.ime_set_composition(text.as_str(), cursor);
                    self.outputs(outputs, &mut out);
                }
            }
            ToRenderer::ImeCommit(text) => {
                let before = self.control_snapshot(false);
                if let Some(p) = self.page.as_mut() {
                    let outputs = p.ime_commit(text.as_str());
                    self.outputs(outputs, &mut out);
                }
                self.after_input(
                    before,
                    "insertFromComposition",
                    Some(text.as_str()),
                    &mut out,
                );
            }
            ToRenderer::BeginFrame { time_ms } => {
                begin_frame = true;
                if self.lifecycle == Lifecycle::Active {
                    self.on_page(&mut out, |s, d| s.js.run_animation_frame(d));
                }
                if let Some(p) = self.page.as_mut() {
                    if p.advance_animations(time_ms) {
                        self.invalidate();
                    }
                }
            }
            ToRenderer::Wake => {
                // The browser forgot the wake it sent; the timer reported is due by its
                // clock.
                let sent = self.wake_sent.take();
                if self.lifecycle != Lifecycle::Frozen {
                    let until =
                        |loading: bool| sent.and_then(|(l, due)| (l == loading).then_some(due));
                    let page_until = until(false);
                    self.on_page(&mut out, |s, d| {
                        s.js.run_timers(d, page_until);
                    });
                    if let Some((s, d)) = self.loading.as_mut().and_then(loading_parts) {
                        s.js.run_timers(d, until(true));
                    }
                }
            }
            ToRenderer::Shutdown => {
                self.shut_down = true;
                self.page = None;
                self.loading = None;
                self.js = None;
                self.requests.clear();
                self.fetch_heads.clear();
                return out;
            }
        }
        self.finish_handle(begin_frame, mem, out)
    }

    /// The steps after every message: scripts and what they asked for settle, then the
    /// frame and the wake.
    fn finish_handle(
        &mut self,
        begin_frame: bool,
        mem: &dyn HostMemory,
        mut out: Vec<FromRenderer>,
    ) -> Vec<FromRenderer> {
        // The rendering update's script steps (resize/scroll events, media queries,
        // observers, WP-W4) run with the layout script just changed.
        if self.lifecycle != Lifecycle::Frozen {
            self.on_page(&mut out, |s, d| s.js.update_rendering(d));
        }
        // Scripts that script inserted, and what script asked of the page, settle before the
        // frame (bounded: each round may insert more).
        for _ in 0..MAX_SCRIPT_ROUNDS {
            if !self.start_inserted_scripts(&mut out) {
                break;
            }
        }
        self.apply_script_effects(&mut out);
        self.forward_page_requests(&mut out);
        self.maybe_load(&mut out);
        self.maybe_frame(mem, &mut out);
        self.report_wake(&mut out);
        // Every `BeginFrame` is answered, so the browser knows when to send the next one.
        // Waiting animation-frame callbacks ride on the same frames (ADR 0028).
        let frames = self.js.as_ref().is_some_and(|s| s.js.wants_frame());
        let animating = self.page.as_ref().is_some_and(|p| p.animating() || frames)
            && self.lifecycle == Lifecycle::Active;
        if begin_frame || animating != self.animating {
            self.animating = animating;
            out.push(FromRenderer::Animating(animating));
        }
        out
    }

    /// The body is complete: start the parse (HTML pauses at scripts), ask early for the
    /// scripts and style sheets the preload scanner finds, and run until the first wait.
    fn parse_and_request(&mut self, out: &mut Vec<FromRenderer>) {
        let Some(l) = self.loading.as_mut() else {
            return;
        };
        let bytes = std::mem::take(&mut l.bytes);
        let url = Url::parse(l.meta.url.as_str()).ok();
        let mime = l.meta.mime.as_str();
        if !(mime.is_empty() || mime == "text/html" || mime == "application/xhtml+xml") {
            l.doc = Some(parse_document(&bytes, &l.meta, url.as_ref()));
            if media::is_image_document(mime) {
                l.image = Some(bytes);
            }
            self.request_document_sheets(out);
            self.finish_loading(out);
            return;
        }
        let opts = ParseOptions {
            scripting: true,
            ..ParseOptions::default()
        };
        let parser = DocumentParser::new(
            &ByteInput {
                bytes: &bytes,
                override_label: None,
                transport_label: l.meta.charset.as_ref().map(|c| c.as_str().as_bytes()),
                host: url.as_ref().and_then(Url::host_str),
                locale: None,
            },
            &opts,
        );
        let preloads = preload_scan(parser.text());
        l.js.js.set_document_charset(parser.encoding().name());
        l.parser = Some(parser);
        for p in preloads {
            match p {
                Preload::Script { src, module } => {
                    if let Some(u) = resolve(url.as_ref(), &src) {
                        let kind = if module {
                            FetchKind::Module
                        } else {
                            FetchKind::Classic
                        };
                        self.fetch_script(true, u, kind, false, None, out);
                    }
                }
                Preload::Stylesheet { href } => self.request_sheet(href, out),
            }
        }
        self.pump(out);
    }

    /// Ask for style sheet `href` (as written) of the loading document unless it was asked
    /// for already.
    fn request_sheet(&mut self, href: String, out: &mut Vec<FromRenderer>) {
        let Some(l) = self.loading.as_mut() else {
            return;
        };
        if l.sheets.len() >= sheets::MAX_SHEETS || l.sheets.iter().any(|s| s.href == href) {
            return;
        }
        let target = resolve(l.js.base.as_ref(), &href);
        let nav = l.nav;
        l.sheets.push(Sheet {
            href,
            text: None,
            done: target.is_none(),
        });
        let index = l.sheets.len() - 1;
        let Some(target) = target else {
            return;
        };
        match self.new_request(Pending::Sheet { nav, index }) {
            Some(req) => out.push(FromRenderer::RequestResource {
                req,
                url: BoundedString::truncated(target.as_str()),
                kind: ResourceKind::Stylesheet,
            }),
            None => {
                if let Some(s) = self.loading.as_mut().and_then(|l| l.sheets.get_mut(index)) {
                    s.done = true;
                }
            }
        }
    }

    /// Ask for the linked style sheets of the parsed document the preload scanner missed.
    fn request_document_sheets(&mut self, out: &mut Vec<FromRenderer>) {
        let Some(doc) = self.loading.as_ref().and_then(|l| l.doc.as_ref()) else {
            return;
        };
        let recorder = Recorder::default();
        sheets::collect(doc, &recorder);
        for href in recorder.0.into_inner() {
            self.request_sheet(href, out);
        }
    }

    /// Fetch script `url` for the loading document (`loading`) or the committed page. A
    /// parser-inserted `<script>` (`claim`) takes a preloaded fetch of the same URL if one is
    /// unused (and of the same kind). Returns the fetch's index.
    fn fetch_script(
        &mut self,
        loading: bool,
        url: Url,
        kind: FetchKind,
        claim: bool,
        element: Option<NodeId>,
        out: &mut Vec<FromRenderer>,
    ) -> Option<usize> {
        let s = if loading {
            &mut self.loading.as_mut()?.js
        } else {
            self.js.as_mut()?
        };
        if claim {
            if let Some(f) = s
                .fetches
                .iter_mut()
                .position(|f| !f.claimed && f.kind == kind && f.url == url.as_str())
            {
                if let Some(x) = s.fetches.get_mut(f) {
                    x.claimed = true;
                    x.element = element;
                }
                return Some(f);
            }
        }
        if s.fetches.len() >= MAX_SCRIPTS {
            s.js.log(ConsoleLevel::Warn, "too many scripts: some were not loaded");
            return None;
        }
        s.fetches.push(ScriptFetch {
            url: url.as_str().to_owned(),
            kind,
            text: None,
            done: false,
            claimed: claim,
            element,
        });
        let index = s.fetches.len() - 1;
        let nav = s.nav;
        let module = kind != FetchKind::Classic;
        match self.new_request(Pending::Script { nav, index, module }) {
            Some(req) => out.push(FromRenderer::RequestResource {
                req,
                url: BoundedString::truncated(url.as_str()),
                kind: if module {
                    ResourceKind::ModuleScript
                } else {
                    ResourceKind::Script
                },
            }),
            None => {
                let s = if loading {
                    self.loading.as_mut().map(|l| &mut l.js)
                } else {
                    self.js.as_mut()
                };
                if let Some(f) = s.and_then(|s| s.fetches.get_mut(index)) {
                    f.done = true;
                }
            }
        }
        Some(index)
    }

    /// Fetch the modules the realms asked for (WP-W4); each is delivered to its realm as it
    /// arrives ([`Scripting::run_dynamic`]), a refused one at once as a failure.
    fn start_module_imports(&mut self, out: &mut Vec<FromRenderer>) -> bool {
        let mut any = false;
        for loading in [true, false] {
            let urls = if loading {
                self.loading
                    .as_mut()
                    .map(|l| l.js.js.take_module_requests())
            } else {
                self.js.as_mut().map(|s| s.js.take_module_requests())
            }
            .unwrap_or_default();
            any |= !urls.is_empty();
            for key in urls {
                let index = Url::parse(&key).ok().and_then(|u| {
                    self.fetch_script(loading, u, FetchKind::Import, false, None, out)
                });
                let s = if loading {
                    self.loading.as_mut().map(|l| &mut l.js)
                } else {
                    self.js.as_mut()
                };
                let Some(s) = s else {
                    break;
                };
                match index.and_then(|i| s.fetches.get_mut(i).map(|f| (i, f))) {
                    Some((i, f)) => {
                        f.kind = FetchKind::Import;
                        // The realm knows the module by the URL it asked for.
                        f.url = key;
                        s.dynamic.push(i);
                    }
                    None if loading => {
                        if let Some((s, d)) = self.loading.as_mut().and_then(loading_parts) {
                            s.js.provide_module(d, &key, None);
                        }
                    }
                    None => {
                        self.on_page(out, |s, d| s.js.provide_module(d, &key, None));
                    }
                }
            }
        }
        any
    }

    /// Start the external scripts that script inserted (HTML "prepare the script element"
    /// for non-parser-inserted scripts): fetch each, or fire `error` at one without a usable
    /// `src`. They run as they arrive ([`Scripting::run_dynamic`]).
    fn start_inserted_scripts(&mut self, out: &mut Vec<FromRenderer>) -> bool {
        let mut any = self.start_module_imports(out);
        for loading in [true, false] {
            let nodes = if loading {
                self.loading
                    .as_mut()
                    .map(|l| l.js.js.take_inserted_scripts())
            } else {
                self.js.as_mut().map(|s| s.js.take_inserted_scripts())
            }
            .unwrap_or_default();
            any |= !nodes.is_empty();
            for node in nodes {
                let url = {
                    let (base, doc) = if loading {
                        let Some(l) = self.loading.as_mut() else {
                            break;
                        };
                        let base = l.js.base.clone();
                        (base, loading_parts(l).map(|(_, d)| &*d))
                    } else {
                        (
                            self.js.as_ref().and_then(|s| s.base.clone()),
                            self.page.as_ref().map(|p| &p.doc),
                        )
                    };
                    doc.and_then(|d| d.get(node))
                        .and_then(|n| n.attr(atoms::SRC))
                        .filter(|src| !src.trim().is_empty())
                        .and_then(|src| resolve(base.as_ref(), src))
                };
                let index = match url {
                    Some(u) => {
                        self.fetch_script(loading, u, FetchKind::Classic, false, Some(node), out)
                    }
                    None => None,
                };
                match index {
                    Some(i) => {
                        let s = if loading {
                            self.loading.as_mut().map(|l| &mut l.js)
                        } else {
                            self.js.as_mut()
                        };
                        if let Some(s) = s {
                            s.dynamic.push(i);
                        }
                    }
                    None if loading => {
                        if let Some((s, d)) = self.loading.as_mut().and_then(loading_parts) {
                            s.js.fire_event(d, EventTarget::Node(node), "error", false, false);
                        }
                    }
                    None => {
                        self.on_page(out, |s, d| {
                            s.js.fire_event(d, EventTarget::Node(node), "error", false, false);
                        });
                    }
                }
            }
        }
        any
    }

    /// Apply what script asked of the page: control values, focus, activations.
    fn apply_script_effects(&mut self, out: &mut Vec<FromRenderer>) {
        let (Some(s), Some(p)) = (self.js.as_mut(), self.page.as_mut()) else {
            return;
        };
        let mut outputs = Vec::new();
        let mut redraw = false;
        for (node, state) in s.js.take_control_changes() {
            let (value, checked) = match &state {
                Some(st) => (st.value.as_deref(), st.checked),
                None => (None, None),
            };
            redraw |= p.apply_script_control(node, value, checked);
        }
        if let Some(f) = s.js.take_focus_request() {
            outputs.extend(p.focus_from_script(f));
        }
        for a in s.js.take_activations() {
            outputs.extend(p.activate_from_script(a));
        }
        if redraw {
            self.invalidate();
        }
        self.outputs(outputs, out);
    }

    /// Run the parser until it waits for a script or finishes (HTML §13.2.6.4.4 "an end tag
    /// whose tag name is script"); then the steps after parsing.
    fn pump(&mut self, out: &mut Vec<FromRenderer>) {
        loop {
            let Some(l) = self.loading.as_mut() else {
                return;
            };
            if let Some(i) = l.js.blocking {
                if !l.js.fetches.get(i).is_none_or(|f| f.done) {
                    // Wait for the script; its arrival calls `pump` again.
                    return;
                }
                l.js.blocking = None;
                if let Some((s, d)) = loading_parts(l) {
                    s.run_fetched(d, i);
                }
                continue;
            }
            let Some(parser) = l.parser.as_mut() else {
                break;
            };
            match parser.run() {
                ParseStep::Script(node) => self.prepare_script(node, out),
                ParseStep::Done => {
                    if let Some(parser) = l.parser.take() {
                        let o = parser.finish();
                        l.js.js.set_document_charset(o.encoding.name());
                        l.doc = Some(o.document);
                    }
                    self.request_document_sheets(out);
                    break;
                }
            }
        }
        self.finish_loading(out);
    }

    /// The parser reached the end of `<script>` `node` (HTML §4.12.1.1 "prepare the script
    /// element", for parser-inserted classic scripts).
    fn prepare_script(&mut self, node: NodeId, out: &mut Vec<FromRenderer>) {
        let Some(l) = self.loading.as_mut() else {
            return;
        };
        let Some(parser) = l.parser.as_ref() else {
            return;
        };
        let Some(n) = parser.document().get(node) else {
            return;
        };
        let kind = script_kind(n.attr(atoms::TYPE), n.attr(atoms::LANGUAGE));
        l.js.js.mark_script_started(node);
        let src = n.attr(atoms::SRC).map(str::to_owned);
        let is_async = n.attr(atoms::ASYNC).is_some();
        let defer = n.attr(atoms::DEFER).is_some();
        let nonce = n.attr(atoms::NONCE).map(str::to_owned);
        let mut inline = String::new();
        if src.is_none() {
            for c in n.children() {
                if c.kind() == NodeKind::Text {
                    inline.push_str(c.text().unwrap_or(""));
                }
            }
        }
        let module = match kind {
            // A data block.
            None => return,
            Some(ScriptKind::Module) => true,
            Some(ScriptKind::Classic) => false,
        };
        // CSP: an inline script runs only with a matching nonce or hash, or
        // `'unsafe-inline'` (SEC; external ones are checked by the browser).
        if src.is_none()
            && !l
                .js
                .js
                .csp()
                .allows_inline_script(nonce.as_deref(), &inline)
        {
            l.js.js.log(
                ConsoleLevel::Error,
                "Refused to execute an inline script because it violates the Content Security                  Policy",
            );
            return;
        }
        // A module script is deferred unless `async` (HTML §4.12.1.1); an inline one waits
        // for its turn like an external one that already arrived.
        if module && src.is_none() {
            if l.js.fetches.len() >= MAX_SCRIPTS {
                l.js.js
                    .log(ConsoleLevel::Warn, "too many scripts: some were not loaded");
                return;
            }
            let n = l.js.fetches.len();
            let doc_url = l.meta.url.as_str();
            l.js.fetches.push(ScriptFetch {
                url: format!("{doc_url}#module-{n}"),
                kind: FetchKind::Module,
                text: Some(inline),
                done: true,
                claimed: true,
                element: Some(node),
            });
            if is_async {
                l.js.asyncs.push(n);
            } else {
                l.js.deferred.push_back(n);
            }
            return;
        }
        let Some(src) = src else {
            if let Some((s, d)) = loading_parts(l) {
                s.js.run_script_element(d, &inline, node);
            }
            return;
        };
        // An empty `src` is an error (the `error` event is W2), not the page itself.
        let Some(url) = (!src.trim().is_empty())
            .then(|| resolve(l.js.base.as_ref(), &src))
            .flatten()
        else {
            return;
        };
        let fetch_kind = if module {
            FetchKind::Module
        } else {
            FetchKind::Classic
        };
        let Some(index) = self.fetch_script(true, url, fetch_kind, true, Some(node), out) else {
            return;
        };
        let Some(l) = self.loading.as_mut() else {
            return;
        };
        if is_async {
            l.js.asyncs.push(index);
        } else if defer || module {
            l.js.deferred.push_back(index);
        } else {
            l.js.blocking = Some(index);
        }
    }

    /// After parsing: the `defer` scripts in order, `DOMContentLoaded`, then the commit.
    fn finish_loading(&mut self, out: &mut Vec<FromRenderer>) {
        let Some(l) = self.loading.as_mut() else {
            return;
        };
        if l.parser.is_some() {
            return;
        }
        let Some((s, d)) = loading_parts(l) else {
            return;
        };
        s.run_asyncs(d);
        while let Some(&i) = s.deferred.front() {
            if !s.fetches.get(i).is_none_or(|f| f.done) {
                return;
            }
            s.deferred.pop_front();
            s.run_fetched(d, i);
        }
        if !s.dcl {
            s.dcl = true;
            s.js.set_ready_state(ReadyState::Interactive);
            s.js.fire_event(d, EventTarget::Document, "DOMContentLoaded", true, false);
        }
        self.commit_if_ready(out);
    }

    /// Fire `load` once the page committed and its `async` scripts ran.
    fn maybe_load(&mut self, out: &mut Vec<FromRenderer>) {
        // Scripts inserted by the last script delay `load` too.
        for _ in 0..MAX_SCRIPT_ROUNDS {
            if !self.start_inserted_scripts(out) {
                break;
            }
        }
        if self
            .js
            .as_ref()
            .is_none_or(|s| s.loaded || !s.dcl || !s.asyncs.is_empty() || !s.dynamic.is_empty())
        {
            return;
        }
        self.on_page(out, |s, d| {
            s.loaded = true;
            s.js.set_ready_state(ReadyState::Complete);
            s.js.fire_event(d, EventTarget::Window, "load", false, false);
        });
    }

    /// Run `f` with the committed page's scripts and document; if the document changed,
    /// restyle and lay it out again (and pick up new images and a new title). The page is
    /// lent to the event loop meanwhile, so geometry and computed style can lay it out
    /// (WP-W4).
    fn on_page(
        &mut self,
        out: &mut Vec<FromRenderer>,
        f: impl FnOnce(&mut Scripting, &mut Document),
    ) {
        let (Some(s), Some(mut page)) = (self.js.as_mut(), self.page.take()) else {
            return;
        };
        let placeholder = self.spare_doc.take().unwrap_or_default();
        let mut doc = std::mem::replace(&mut page.doc, placeholder);
        let version = doc.version();
        s.js.lend_page(page, version);
        f(s, &mut doc);
        // The event loop never drops the page it holds.
        let Some((mut page, fresh, scrolled)) = s.js.take_page() else {
            return;
        };
        self.spare_doc = Some(std::mem::replace(&mut page.doc, doc));
        let changed = page.doc.version() != version;
        if changed && fresh != Some(page.doc.version()) {
            page.rescan_controls();
            page.restyle();
        }
        let title = changed.then(|| document_title(&page.doc));
        let outputs = if changed {
            page.pending_resources()
        } else {
            Vec::new()
        };
        self.page = Some(page);
        if scrolled {
            self.frame_owed = true;
        }
        let Some(title) = title else {
            return;
        };
        if title != self.title {
            out.push(FromRenderer::TitleChanged(BoundedString::truncated(&title)));
            self.title = title;
        }
        self.invalidate();
        self.outputs(outputs, out);
    }

    /// Tell the browser when the next timer is due (`WakeAfter`, ADR 0028), when that
    /// changed.
    fn report_wake(&mut self, out: &mut Vec<FromRenderer>) {
        let page = self
            .js
            .as_ref()
            .and_then(|s| Some((false, s.js.next_due_us()?, s.js.next_wake_ms()?)));
        let loading = self
            .loading
            .as_ref()
            .and_then(|l| Some((true, l.js.js.next_due_us()?, l.js.js.next_wake_ms()?)));
        let next = match (page, loading) {
            (Some(a), Some(b)) => Some(if b.2 < a.2 { b } else { a }),
            (a, b) => a.or(b),
        };
        let key = next.map(|(which, due, _)| (which, due));
        if key != self.wake_sent {
            self.wake_sent = key;
            out.push(FromRenderer::WakeAfter(next.map(|n| n.2)));
        }
    }

    /// The event loop of the newest document: the one loading, else the committed one.
    fn newest_loop(&mut self) -> Option<&mut EventLoop> {
        match self.loading.as_mut() {
            Some(l) => Some(&mut l.js.js),
            None => self.js.as_mut().map(|s| &mut s.js),
        }
    }

    /// Give fetch `id` of navigation `nav`'s realm its answer (`None`: a network error).
    fn fetch_answer(
        &mut self,
        nav: NavId,
        id: u32,
        answer: Option<resincore_webapi::FetchResponse>,
        out: &mut Vec<FromRenderer>,
    ) {
        let deliver = |s: &mut Scripting, d: &mut Document| match answer {
            Some(r) => s.js.deliver_fetch(d, id, r),
            None => s.js.fail_fetch(d, id),
        };
        if let Some((s, d)) = self
            .loading
            .as_mut()
            .filter(|l| l.nav == nav)
            .and_then(loading_parts)
        {
            deliver(s, d);
        } else if self.js.as_ref().is_some_and(|s| s.nav == nav) {
            self.on_page(out, deliver);
        }
    }

    /// Send the browser what script asked for (fetches, cookies, storage, history) since the
    /// last message.
    fn forward_page_requests(&mut self, out: &mut Vec<FromRenderer>) {
        if let Some(nav) = self.loading.as_ref().map(|l| l.nav) {
            let requests = self
                .loading
                .as_mut()
                .map(|l| l.js.js.take_page_requests())
                .unwrap_or_default();
            let mut failed = Vec::new();
            for r in requests {
                match r {
                    // The document has no URL in the tab yet: its commit carries the new one.
                    PageRequest::UrlChanged { url, .. } => {
                        if let (Some(l), Some(u)) = (self.loading.as_mut(), IpcUrl::new(url)) {
                            l.meta.url = u;
                        }
                    }
                    r => self.page_request(nav, r, &mut failed, out),
                }
            }
            if let Some((s, d)) = self
                .loading
                .as_mut()
                .filter(|l| l.nav == nav)
                .and_then(loading_parts)
            {
                for id in failed {
                    s.js.fail_fetch(d, id);
                }
            }
        }
        let Some(nav) = self.js.as_ref().map(|s| s.nav) else {
            return;
        };
        let requests = self
            .js
            .as_mut()
            .map(|s| s.js.take_page_requests())
            .unwrap_or_default();
        let mut failed = Vec::new();
        for r in requests {
            if let PageRequest::UrlChanged { url, replace } = r {
                self.url_changed(&url, replace, out);
            } else {
                self.page_request(nav, r, &mut failed, out);
            }
        }
        if !failed.is_empty() {
            self.on_page(out, |s, d| {
                for id in failed {
                    s.js.fail_fetch(d, id);
                }
            });
        }
    }

    /// `history.pushState`/`replaceState` or a fragment change of the committed page.
    fn url_changed(&mut self, url: &str, replace: bool, out: &mut Vec<FromRenderer>) {
        let Ok(new) = Url::parse(url) else {
            return;
        };
        let same_origin = self
            .url
            .as_ref()
            .is_some_and(|u| u.origin().same_origin(&new.origin()));
        let Some(ipc) = IpcUrl::new(url).filter(|_| same_origin) else {
            return;
        };
        if let Some(p) = self.page.as_mut() {
            p.set_url(url);
            p.set_image_base_url(url);
        }
        self.url = Some(new);
        out.push(FromRenderer::UrlChanged { url: ipc, replace });
    }

    /// One request of navigation `nav`'s realm; fetches that cannot be sent go to `failed`.
    fn page_request(
        &mut self,
        nav: NavId,
        r: PageRequest,
        failed: &mut Vec<u32>,
        out: &mut Vec<FromRenderer>,
    ) {
        match r {
            PageRequest::Fetch(f) => match self.fetch_message(nav, f.id, &f) {
                Some(m) => out.push(m),
                None => failed.push(f.id),
            },
            PageRequest::Abort(id) => {
                let req = self.requests.iter().find_map(|(r, p)| {
                    matches!(p, Pending::Fetch { nav: n, id: i } if *n == nav && *i == id)
                        .then_some(*r)
                });
                if let Some(req) = req {
                    self.requests.remove(&req);
                    self.fetch_heads.remove(&req);
                    out.push(FromRenderer::AbortFetch(req));
                }
            }
            PageRequest::SetCookie(c) => {
                if let Some(c) = BoundedString::new(c) {
                    out.push(FromRenderer::SetCookie(c));
                }
            }
            PageRequest::Storage(session, change) => {
                use resincore_ipc::renderer::StorageEdit;
                let edit = match change {
                    StorageChange::Set { key, value } => BoundedString::new(key)
                        .zip(BoundedString::new(value))
                        .map(|(key, value)| StorageEdit::Set { key, value }),
                    StorageChange::Remove(key) => BoundedString::new(key).map(StorageEdit::Remove),
                    StorageChange::Clear => Some(StorageEdit::Clear),
                };
                // A value over the contract's limit stays in this document only.
                if let Some(edit) = edit {
                    out.push(FromRenderer::StorageChanged { session, edit });
                }
            }
            PageRequest::Navigate { url, replace: _ } => {
                let nav = PageOutput::Navigate {
                    url,
                    method: resincore_ipc::types::NavMethod::Get,
                    body: None,
                    disposition: resincore_ipc::types::Disposition::CurrentTab,
                    user_gesture: false,
                };
                if let Some(m) = convert_output(nav) {
                    out.push(m);
                }
            }
            PageRequest::UrlChanged { .. } => {}
            PageRequest::Go(delta) => out.push(FromRenderer::HistoryGo(delta)),
        }
    }

    /// The `Fetch` message for fetch `id`, registering its request id; `None` if it cannot
    /// be sent (a method the network does not speak, a body or URL over the limits, too many
    /// requests).
    fn fetch_message(&mut self, nav: NavId, id: u32, f: &FetchRequest) -> Option<FromRenderer> {
        use resincore_ipc::net::{Credentials, NetMethod};
        use resincore_ipc::renderer::FetchMode as Mode;
        let method = match f.method.as_str() {
            "GET" => NetMethod::Get,
            "HEAD" => NetMethod::Head,
            "POST" => NetMethod::Post,
            "PUT" => NetMethod::Put,
            "DELETE" => NetMethod::Delete,
            "PATCH" => NetMethod::Patch,
            "OPTIONS" => NetMethod::Options,
            _ => return None,
        };
        let url = IpcUrl::new(f.url.clone())?;
        let body = match &f.body {
            Some(b) => Some(BoundedVec::<u8, MAX_FORM_BODY>::new(b.clone())?),
            None => None,
        };
        let headers = f
            .headers
            .iter()
            .filter_map(|(k, v)| {
                Some((
                    BoundedString::new(k.clone())?,
                    BoundedString::new(v.clone())?,
                ))
            })
            .take(resincore_ipc::net::MAX_HEADERS)
            .collect();
        let mode = match f.mode {
            resincore_webapi::FetchMode::Cors => Mode::Cors,
            resincore_webapi::FetchMode::NoCors => Mode::NoCors,
            resincore_webapi::FetchMode::SameOrigin => Mode::SameOrigin,
        };
        let credentials = match f.credentials {
            resincore_webapi::FetchCredentials::Omit => Credentials::Omit,
            resincore_webapi::FetchCredentials::SameOrigin => Credentials::SameOrigin,
            resincore_webapi::FetchCredentials::Include => Credentials::Include,
        };
        let req = self.new_request(Pending::Fetch { nav, id })?;
        Some(FromRenderer::Fetch {
            req,
            url,
            method,
            headers: BoundedVec::new(headers).unwrap_or_default(),
            body,
            mode,
            credentials,
        })
    }

    fn new_request(&mut self, what: Pending) -> Option<ReqId> {
        if self.requests.len() >= MAX_OUTSTANDING {
            return None;
        }
        let req = ReqId(self.next_req);
        self.next_req = self.next_req.wrapping_add(1).max(1);
        self.requests.insert(req, what);
        Some(req)
    }

    /// `SetLifecycle` (design §16.1). Freezing drops the page's caches and forgets the tiles
    /// shown (the browser releases them); thawing asks again for the images dropped then.
    fn set_lifecycle(&mut self, state: Lifecycle, out: &mut Vec<FromRenderer>) {
        let was = self.lifecycle;
        self.lifecycle = state;
        if let Some(p) = self.page.as_mut() {
            p.set_lifecycle(state);
        }
        let background = state != Lifecycle::Active;
        if let Some(s) = self.js.as_mut() {
            s.js.set_background(background);
        }
        if let Some(l) = self.loading.as_mut() {
            l.js.js.set_background(background);
        }
        if state == Lifecycle::Frozen && was != Lifecycle::Frozen {
            if let Some(p) = self.page.as_mut() {
                p.drop_caches();
            }
            self.shown.clear();
            self.invalidate();
            self.stats.freezes += 1;
        }
        if was == Lifecycle::Frozen && state != Lifecycle::Frozen {
            if let Some(p) = self.page.as_mut() {
                let outputs = p.pending_resources();
                self.outputs(outputs, out);
            }
        }
        if state == Lifecycle::Active {
            self.frame_owed = true;
        }
    }

    /// Lay the page out and commit once every style sheet has arrived or failed.
    fn commit_if_ready(&mut self, out: &mut Vec<FromRenderer>) {
        let ready = self
            .loading
            .as_ref()
            .is_some_and(|l| l.doc.is_some() && l.js.dcl && l.sheets.iter().all(|s| s.done));
        if !ready {
            return;
        }
        let Some(mut l) = self.loading.take() else {
            return;
        };
        let Some(doc) = l.doc.take() else {
            return;
        };
        // Requests of the previous page are answered into nothing from now on.
        let nav = l.nav;
        self.requests.retain(|_, p| match p {
            Pending::Sheet { .. } | Pending::Script { .. } => true,
            Pending::Fetch { nav: n, .. } => *n == nav,
            Pending::Page(_) => false,
        });
        let requests = &self.requests;
        self.fetch_heads.retain(|r, _| requests.contains_key(r));
        let title = document_title(&doc);
        let opts = LoadOptions {
            loader: &Loaded(&l.sheets),
            base_url: Some(l.meta.url.as_str()),
            color_scheme: self.color_scheme,
            ..LoadOptions::default()
        };
        let mut page = Page::from_document_with(doc, self.viewport, &opts);
        page.set_lifecycle(self.lifecycle);
        // Characters no face maps are asked of the browser (platform fallback fonts).
        page.set_system_fonts(true);
        // `RESINCORE_REDUCED_MOTION=1`: match `prefers-reduced-motion: reduce` (reading the
        // OS setting is follow-up work; css-animations design §7).
        if self.reduces_motion() {
            page.set_reduced_motion(true);
        }
        page.set_animations_enabled(true);
        page.set_scripted_submit(true);
        // Relative links, form actions and `<img src>` resolve against the document's final
        // URL.
        page.set_url(l.meta.url.as_str());
        page.set_image_base_url(l.meta.url.as_str());
        if let Some(bytes) = l.image.take() {
            page.provide_image(l.meta.url.as_str(), &bytes);
        }
        self.page = Some(page);
        self.js = Some(l.js);
        self.dom = dom_events::DomInput::default();
        self.url = Url::parse(l.meta.url.as_str()).ok();
        self.invalidate();
        self.stats.commits += 1;
        out.push(FromRenderer::DidCommitNavigation {
            nav: l.nav,
            url: l.meta.url,
            title: BoundedString::truncated(&title),
        });
        self.title = title;
        if let Some(p) = self.page.as_mut() {
            let outputs = p.pending_resources();
            self.outputs(outputs, out);
        }
        self.maybe_load(out);
    }

    fn resource(
        &mut self,
        req: ReqId,
        result: Result<Vec<u8>, ResourceError>,
        out: &mut Vec<FromRenderer>,
    ) {
        let Some(pending) = self.requests.remove(&req) else {
            return;
        };
        match pending {
            // Answered in `handle`.
            Pending::Fetch { .. } => {}
            Pending::Sheet { nav, index } => {
                let Some(l) = self.loading.as_mut().filter(|l| l.nav == nav) else {
                    return;
                };
                if let Some(s) = l.sheets.get_mut(index) {
                    s.done = true;
                    s.text = result
                        .ok()
                        .filter(|b| b.len() <= MAX_STYLESHEET_BYTES)
                        .map(|b| {
                            let t = String::from_utf8_lossy(&b);
                            t.strip_prefix('\u{FEFF}').unwrap_or(&t).to_owned()
                        });
                }
                self.commit_if_ready(out);
            }
            Pending::Page(page_req) => {
                if let Some(p) = self.page.as_mut() {
                    let outputs = p.resource_arrived(page_req, result.as_deref().map_err(|e| *e));
                    self.outputs(outputs, out);
                }
            }
            Pending::Script { nav, index, .. } => {
                let text = result
                    .ok()
                    .filter(|b| b.len() <= MAX_SCRIPT_BYTES)
                    .map(|b| {
                        let t = String::from_utf8_lossy(&b);
                        t.strip_prefix('\u{FEFF}').unwrap_or(&t).to_owned()
                    });
                let set = |s: &mut Scripting| {
                    if let Some(f) = s.fetches.get_mut(index) {
                        f.done = true;
                        f.text = text;
                    }
                };
                if let Some(l) = self.loading.as_mut().filter(|l| l.nav == nav) {
                    set(&mut l.js);
                    if let Some((s, d)) = loading_parts(l) {
                        s.run_asyncs(d);
                        s.run_dynamic(d);
                    }
                    self.pump(out);
                } else if let Some(s) = self.js.as_mut().filter(|s| s.nav == nav) {
                    set(s);
                    self.on_page(out, |s, d| {
                        s.run_asyncs(d);
                        s.run_dynamic(d);
                    });
                    self.maybe_load(out);
                }
            }
        }
    }

    /// What the browser does with input when no script intervenes.
    fn input_default(&mut self, event: &InputEvent, out: &mut Vec<FromRenderer>) {
        let Some(p) = self.page.as_mut() else {
            return;
        };
        let scroll = p.root_scroll();
        let outputs = p.handle_input(event, scroll);
        let consumed = outputs.iter().any(|o| matches!(o, PageOutput::Redraw(_)));
        self.outputs(outputs, out);
        let vh = i64::from(self.viewport.height);
        let target = match event {
            InputEvent::Wheel { delta_y, mode, .. } => {
                let dy = match mode {
                    WheelMode::Pixel => i64::from(*delta_y) / 64,
                    WheelMode::Line => i64::from(*delta_y) * LINE_PX / 64,
                };
                Some(i64::from(scroll) + dy)
            }
            // Keyboard scrolling when the page did not use the key (no focused control
            // redrew).
            InputEvent::KeyDown {
                key: Key::Named(k),
                mods,
                ..
            } if !consumed && mods.0 & !resincore_ipc::types::Modifiers::SHIFT == 0 => {
                let page_step = (vh - 2 * LINE_PX).max(LINE_PX);
                let s = i64::from(scroll);
                match k {
                    NamedKey::ArrowDown => Some(s + 3 * LINE_PX),
                    NamedKey::ArrowUp => Some(s - 3 * LINE_PX),
                    NamedKey::PageDown => Some(s + page_step),
                    NamedKey::PageUp => Some(s - page_step),
                    NamedKey::Space if mods.has(resincore_ipc::types::Modifiers::SHIFT) => {
                        Some(s - page_step)
                    }
                    NamedKey::Space => Some(s + page_step),
                    NamedKey::Home => Some(0),
                    NamedKey::End => Some(i64::from(i32::MAX)),
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some(t) = target {
            self.scroll_to(t.clamp(0, i64::from(i32::MAX)) as i32);
        }
    }

    /// The page's pixels changed: every tile is stale and the next frame repaints the
    /// viewport.
    fn invalidate(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.full_damage = true;
        self.frame_owed = true;
    }

    fn scroll_to(&mut self, y: i32) {
        if let Some(p) = self.page.as_mut() {
            if p.set_root_scroll(y) {
                self.frame_owed = true;
            }
        }
    }

    /// Turn page outputs into messages (requests get host ids).
    fn outputs(&mut self, outputs: Vec<PageOutput>, out: &mut Vec<FromRenderer>) {
        for o in outputs {
            match o {
                PageOutput::Redraw(_) => self.invalidate(),
                PageOutput::RequestResource { req, url, kind } => {
                    let ok = url.len() <= 8192;
                    match ok.then(|| self.new_request(Pending::Page(req))).flatten() {
                        Some(host_req) => out.push(FromRenderer::RequestResource {
                            req: host_req,
                            url: BoundedString::truncated(&url),
                            kind,
                        }),
                        None => {
                            if let Some(p) = self.page.as_mut() {
                                let more = p.resource_arrived(req, Err(ResourceError::Blocked));
                                // A refusal does not start new requests; drop further output.
                                for m in more {
                                    if matches!(m, PageOutput::Redraw(_)) {
                                        self.invalidate();
                                    }
                                }
                            }
                        }
                    }
                }
                PageOutput::ScrollTo(y) => self.scroll_to(y),
                PageOutput::Submit { form, submitter } => {
                    // HTML §4.10.21.3 "submit": a cancelable `submit` event first.
                    let mut go = true;
                    self.on_page(out, |s, d| {
                        go =
                            s.js.fire_event(d, EventTarget::Node(form), "submit", true, true);
                    });
                    if go {
                        if let Some(p) = self.page.as_mut() {
                            let more = p.submit_form(form, submitter);
                            self.outputs(more, out);
                        }
                    }
                }
                PageOutput::FormStateChanged => {
                    if let Some(p) = self.page.as_ref() {
                        if let Some(v) = BoundedVec::<u8, MAX_FORM_STATE>::new(p.form_state()) {
                            out.push(FromRenderer::FormState(v));
                        }
                    }
                }
                other => {
                    if let Some(m) = convert_output(other) {
                        out.push(m);
                    }
                }
            }
        }
    }

    /// Draw the tiles that are missing or stale and send a `Frame` if anything changed.
    fn maybe_frame(&mut self, mem: &dyn HostMemory, out: &mut Vec<FromRenderer>) {
        if !self.frame_owed {
            return;
        }
        let Some(page) = self.page.as_mut() else {
            return;
        };
        if self.lifecycle != Lifecycle::Active {
            return;
        }
        self.frame_owed = false;
        let scroll = page.root_scroll();
        if scroll != self.painted_scroll {
            self.painted_scroll = scroll;
            // Tiles hold document rows; fixed and sticky boxes sit at rows that depend on
            // the scroll offset, so every tile drawn at another offset is stale.
            if page.has_viewport_anchored() {
                self.epoch = self.epoch.wrapping_add(1);
                self.full_damage = true;
            }
        }
        let (vw, vh) = (self.viewport.width, self.viewport.height);
        let side = TILE_SIDE as i32;
        let cols = vw.div_ceil(TILE_SIDE).clamp(1, MAX_SIDE / TILE_SIDE) as i32;
        let first_row = scroll.div_euclid(side) * side;
        let bottom = i64::from(scroll) + i64::from(vh);
        let mut updates = BoundedVec::<TileUpdate, MAX_TILES>::default();
        let mut strip: Option<Canvas> = None;
        let mut tile = vec![0u32; TILE_PIXELS];
        let mut y = first_row;
        let mut short = false;
        while i64::from(y) < bottom {
            let mut strip_y = None;
            for c in 0..cols {
                let pos = (c * side, y);
                if self.shown.get(&pos).is_some_and(|(_, e)| *e == self.epoch) {
                    continue;
                }
                let Some(&id) = self.free.iter().next() else {
                    short = true;
                    break;
                };
                let Some(&shm) = self.granted.get(&id) else {
                    self.free.remove(&id);
                    continue;
                };
                if strip_y != Some(y) {
                    let s = strip.get_or_insert_with(|| {
                        Canvas::new(cols as u32 * TILE_SIDE, TILE_SIDE).unwrap_or_default()
                    });
                    // Document row `y` at strip row 0, with the real scroll offset so
                    // fixed and sticky boxes land where the viewport shows them.
                    let top = (i64::from(scroll) - i64::from(y))
                        .clamp(i64::from(i32::MIN), i64::from(i32::MAX))
                        as i32;
                    page.paint_strip(scroll, top, s);
                    strip_y = Some(y);
                }
                let Some(s) = strip.as_ref() else {
                    break;
                };
                copy_tile(s, (c * side) as usize, &mut tile);
                self.free.remove(&id);
                if !mem.write_tile(shm, &tile) {
                    // A region this renderer cannot write is never offered again.
                    self.granted.remove(&id);
                    continue;
                }
                self.stats.tiles_drawn += 1;
                self.shown.insert(pos, (id, self.epoch));
                if updates
                    .push(TileUpdate {
                        tile: id,
                        x: pos.0,
                        y: pos.1,
                    })
                    .is_err()
                {
                    short = true;
                    break;
                }
            }
            if short {
                break;
            }
            y = y.saturating_add(side);
            if y == i32::MAX {
                break;
            }
        }
        if short {
            // Drawn again when tiles come back (`TilesReleased` / `GrantTiles`).
            self.frame_owed = true;
        }
        let full = self.full_damage;
        self.full_damage = false;
        let damage = if full {
            IpcRect {
                x: 0,
                y: 0,
                width: px64(vw),
                height: px64(vh),
            }
        } else {
            union_damage(updates.as_slice(), scroll, vw, vh)
        };
        let content_w = vw;
        let content_h = page.content_height();
        self.stats.frames += 1;
        out.push(FromRenderer::Frame {
            tiles: updates,
            damage,
            content: (content_w, content_h),
            scroll: IpcPoint {
                x: 0,
                y: scroll.saturating_mul(64),
            },
        });
    }
}

fn px64(v: u32) -> i32 {
    (i64::from(v) * 64).min(i64::from(i32::MAX)) as i32
}

/// The viewport area (1/64 px) covered by `updates` at scroll `scroll`.
fn union_damage(updates: &[TileUpdate], scroll: i32, vw: u32, vh: u32) -> IpcRect {
    let (mut x0, mut y0, mut x1, mut y1) = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
    for u in updates {
        let ty = i64::from(u.y) - i64::from(scroll);
        x0 = x0.min(i64::from(u.x));
        y0 = y0.min(ty);
        x1 = x1.max(i64::from(u.x) + i64::from(TILE_SIDE));
        y1 = y1.max(ty + i64::from(TILE_SIDE));
    }
    let (x0, y0) = (x0.max(0), y0.max(0));
    let (x1, y1) = (x1.min(i64::from(vw)), y1.min(i64::from(vh)));
    if x1 <= x0 || y1 <= y0 {
        return IpcRect::default();
    }
    IpcRect {
        x: (x0 * 64) as i32,
        y: (y0 * 64) as i32,
        width: ((x1 - x0) * 64) as i32,
        height: ((y1 - y0) * 64) as i32,
    }
}

/// Copy the 256 × 256 square at column `x0` of a 256-row `strip` into `tile`.
fn copy_tile(strip: &Canvas, x0: usize, tile: &mut [u32]) {
    let stride = strip.width as usize;
    let side = TILE_SIDE as usize;
    for (row, dst) in tile.chunks_exact_mut(side).enumerate() {
        let start = row * stride + x0;
        match strip.pixels.get(start..start + side) {
            Some(src) => dst.copy_from_slice(src),
            None => dst.fill(0),
        }
    }
}

/// Bytes for a message: inline when small, else a one-shot region, else cut to fit inline.
fn to_bytes(data: &[u8], mem: &dyn HostMemory) -> Bytes {
    if data.len() > resincore_ipc::MAX_INLINE_BYTES {
        if let (Some(shm), Ok(len)) = (mem.put_bytes(data), u32::try_from(data.len())) {
            return Bytes::Shared { shm, len };
        }
    }
    let n = data.len().min(resincore_ipc::MAX_INLINE_BYTES);
    Bytes::Inline(BoundedVec::new(data[..n].to_vec()).unwrap_or_default())
}

/// The message for a page output that needs no host state (`None` when it cannot be sent:
/// a URL or body over the contract's limits).
pub fn convert_output(output: PageOutput) -> Option<FromRenderer> {
    Some(match output {
        PageOutput::Navigate {
            url,
            method,
            body,
            disposition,
            user_gesture,
        } => FromRenderer::RequestNavigation {
            url: IpcUrl::new(url)?,
            method,
            body: match body {
                Some(b) => Some(BoundedVec::<u8, MAX_FORM_BODY>::new(b)?),
                None => None,
            },
            disposition,
            user_gesture,
        },
        PageOutput::Cursor(c) => FromRenderer::CursorChanged(c),
        PageOutput::Title(t) => {
            FromRenderer::TitleChanged(BoundedString::<MAX_TITLE>::truncated(&collapse(&t)))
        }
        PageOutput::ImeCaret(r) => FromRenderer::ImeCaret(r.map(|r| IpcRect {
            x: r.x.saturating_mul(64),
            y: r.y.saturating_mul(64),
            width: px64(r.width),
            height: px64(r.height),
        })),
        PageOutput::FindResult { matches, current } => {
            FromRenderer::FindResult { matches, current }
        }
        PageOutput::RequestResource { req, url, kind } => FromRenderer::RequestResource {
            req,
            url: IpcUrl::new(url)?,
            kind,
        },
        PageOutput::Redraw(_)
        | PageOutput::FormStateChanged
        | PageOutput::ScrollTo(_)
        | PageOutput::Submit { .. } => {
            return None;
        }
    })
}

/// Parse a document body by its MIME type: HTML (with the transport charset), images as an
/// image document ([`media`]), plain text as preformatted text, anything else as a short
/// notice.
fn parse_document(bytes: &[u8], meta: &ResponseMeta, url: Option<&Url>) -> Document {
    let mime = meta.mime.as_str();
    let opts = ParseOptions::default();
    if mime.is_empty() || mime == "text/html" || mime == "application/xhtml+xml" {
        let host = url.and_then(Url::host_str);
        return resincore_html::parse_bytes(
            &ByteInput {
                bytes,
                override_label: None,
                transport_label: meta.charset.as_ref().map(|c| c.as_str().as_bytes()),
                host,
                locale: None,
            },
            &opts,
        )
        .document;
    }
    let html = if media::is_image_document(mime) {
        media::image_document(bytes, url)
    } else if mime.starts_with("text/") {
        format!(
            "<pre>{}</pre>",
            escape_html(&String::from_utf8_lossy(bytes))
        )
    } else {
        format!(
            "<p>This page is of type {} and cannot be shown.</p>",
            escape_html(mime)
        )
    };
    resincore_html::parse_str(&html, &opts).document
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
    out
}

/// Whitespace runs collapsed to one space, trimmed.
fn collapse(s: &str) -> String {
    s.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
}

/// Text of the first `<title>`, collapsed, at most [`MAX_TITLE`] bytes.
pub fn document_title(doc: &Document) -> String {
    let Some(root) = doc.get(doc.root()) else {
        return String::new();
    };
    let Some(t) = root.descendants().find(|n| n.is_html(atoms::TITLE)) else {
        return String::new();
    };
    let mut raw = String::new();
    for c in t.children() {
        if c.kind() == NodeKind::Text {
            let s = c.text().unwrap_or("");
            if raw.len() + s.len() > 4 * MAX_TITLE {
                break;
            }
            raw.push_str(s);
        }
    }
    BoundedString::<MAX_TITLE>::truncated(&collapse(&raw)).into_string()
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    use resincore_ipc::types::{
        CursorKind, Disposition, Modifiers, MouseButton, NavMethod, RendererId,
    };

    use super::*;
    use crate::page::PxRect;

    /// Tile regions `0..n` and one-shot byte regions from `1000`.
    #[derive(Default)]
    struct Mem {
        tiles: RefCell<BTreeMap<u32, Vec<u32>>>,
        blobs: RefCell<BTreeMap<u32, Vec<u8>>>,
        watch: Option<std::sync::Arc<crate::watch::ScriptWatch>>,
    }

    impl HostMemory for Mem {
        fn write_tile(&self, shm: ShmId, pixels: &[u32]) -> bool {
            if shm.0 >= 1000 || pixels.len() != TILE_PIXELS {
                return false;
            }
            self.tiles.borrow_mut().insert(shm.0, pixels.to_vec());
            true
        }
        fn take_bytes(&self, shm: ShmId, len: u32) -> Option<Vec<u8>> {
            let mut b = self.blobs.borrow_mut().remove(&shm.0)?;
            b.truncate(len as usize);
            Some(b)
        }
        fn put_bytes(&self, bytes: &[u8]) -> Option<ShmId> {
            let mut blobs = self.blobs.borrow_mut();
            let id = 1000 + blobs.len() as u32;
            blobs.insert(id, bytes.to_vec());
            Some(ShmId(id))
        }
        fn script_watch(&self) -> Option<std::sync::Arc<crate::watch::ScriptWatch>> {
            self.watch.clone()
        }
    }

    fn meta(url: &str) -> ResponseMeta {
        ResponseMeta {
            status: 200,
            url: IpcUrl::new(url).unwrap_or_default(),
            mime: BoundedString::truncated("text/html"),
            charset: None,
        }
    }

    fn chunk(body: u32, data: &[u8]) -> ToRenderer {
        ToRenderer::BodyChunk {
            body: BodyId(body),
            bytes: Bytes::Inline(BoundedVec::new(data.to_vec()).unwrap_or_default()),
        }
    }

    fn start(host: &mut RendererHost, mem: &Mem, tiles: u32) {
        let out = host.handle(
            ToRenderer::Hello {
                build: BuildId([7; 32]),
                renderer: RendererId(1),
                site: None,
            },
            mem,
        );
        assert!(matches!(out.as_slice(), [FromRenderer::Ready { .. }]));
        let grant = (0..tiles).map(|i| (TileId(i), ShmId(i))).collect();
        host.handle(
            ToRenderer::GrantTiles(BoundedVec::new(grant).unwrap_or_default()),
            mem,
        );
        host.handle(
            ToRenderer::Resize {
                width: 300,
                height: 200,
                scale_64: 64,
            },
            mem,
        );
    }

    fn navigate(host: &mut RendererHost, mem: &Mem, url: &str, html: &str) -> Vec<FromRenderer> {
        host.handle(
            ToRenderer::Navigate {
                nav: NavId(5),
                meta: meta(url),
                body: BodyId(9),
            },
            mem,
        );
        host.handle(chunk(9, html.as_bytes()), mem);
        host.handle(ToRenderer::BodyEnd { body: BodyId(9) }, mem)
    }

    #[test]
    fn commits_and_draws_visible_tiles() {
        let mem = Mem::default();
        let mut host = RendererHost::new(BuildId([7; 32]));
        start(&mut host, &mem, 16);
        let out = navigate(
            &mut host,
            &mem,
            "https://a.test/",
            "<title> Hello \n page </title><body style='margin:0;background:#00f'>",
        );
        let [commit, frame] = out.as_slice() else {
            panic!("{out:?}");
        };
        assert!(
            matches!(commit, FromRenderer::DidCommitNavigation { nav: NavId(5), title, url }
            if title.as_str() == "Hello page" && url.as_str() == "https://a.test/")
        );
        let FromRenderer::Frame {
            tiles,
            content,
            scroll,
            ..
        } = frame
        else {
            panic!("{frame:?}");
        };
        // 300 x 200 viewport: 2 columns, 1 row.
        let pos: Vec<_> = tiles.as_slice().iter().map(|t| (t.x, t.y)).collect();
        assert_eq!(pos, [(0, 0), (256, 0)]);
        assert_eq!(content.0, 300);
        assert_eq!(scroll.y, 0);
        let t = &mem.tiles.borrow()[&tiles.as_slice()[0].tile.0];
        assert_eq!(t[0], 0xFF00_00FF, "blue body");
        assert_eq!(host.stats().commits, 1);
    }

    #[test]
    fn stylesheets_are_requested_before_commit() {
        let mem = Mem::default();
        let mut host = RendererHost::new(BuildId::default());
        start(&mut host, &mem, 16);
        let out = navigate(
            &mut host,
            &mem,
            "https://a.test/dir/page.html",
            "<link rel=stylesheet href=s.css><link rel=stylesheet href=s.css><body style=margin:0>",
        );
        let [FromRenderer::RequestResource { req, url, kind }] = out.as_slice() else {
            panic!("{out:?}");
        };
        assert_eq!(url.as_str(), "https://a.test/dir/s.css");
        assert_eq!(*kind, ResourceKind::Stylesheet);
        let out = host.handle(
            ToRenderer::ResourceData {
                req: *req,
                meta: meta("https://a.test/dir/s.css"),
                bytes: Bytes::Inline(
                    BoundedVec::new(b"body{background:#0f0}".to_vec()).unwrap_or_default(),
                ),
            },
            &mem,
        );
        assert!(matches!(
            out.first(),
            Some(FromRenderer::DidCommitNavigation { .. })
        ));
        let Some(FromRenderer::Frame { tiles, .. }) = out.get(1) else {
            panic!("{out:?}");
        };
        let t = &mem.tiles.borrow()[&tiles.as_slice()[0].tile.0];
        assert_eq!(t[0], 0xFF00_FF00, "style sheet applied");
    }

    #[test]
    fn failed_stylesheet_still_commits() {
        let mem = Mem::default();
        let mut host = RendererHost::new(BuildId::default());
        start(&mut host, &mem, 16);
        let out = navigate(
            &mut host,
            &mem,
            "https://a.test/",
            "<link rel=stylesheet href=x.css>",
        );
        let [FromRenderer::RequestResource { req, .. }] = out.as_slice() else {
            panic!("{out:?}");
        };
        let out = host.handle(
            ToRenderer::ResourceFailed {
                req: *req,
                error: ResourceError::Network,
            },
            &mem,
        );
        assert!(matches!(
            out.first(),
            Some(FromRenderer::DidCommitNavigation { .. })
        ));
    }

    #[test]
    fn tiles_wait_for_release_and_scroll_draws_new_rows() {
        let mem = Mem::default();
        let mut host = RendererHost::new(BuildId::default());
        // Two columns × up to two rows visible: give exactly 4 tiles.
        start(&mut host, &mem, 4);
        let tall = "<body style=margin:0><div style='height:2000px;background:#f00'></div>";
        let out = navigate(&mut host, &mem, "https://a.test/", tall);
        let Some(FromRenderer::Frame { tiles, .. }) = out.get(1) else {
            panic!("{out:?}");
        };
        assert_eq!(tiles.as_slice().len(), 2);
        // Scroll by 100 px: row 256 becomes visible and takes the two remaining tiles.
        let out = host.handle(
            ToRenderer::Input(InputEvent::Wheel {
                pos: IpcPoint::default(),
                delta_x: 0,
                delta_y: 100 * 64,
                mode: WheelMode::Pixel,
                mods: Modifiers::default(),
            }),
            &mem,
        );
        let [FromRenderer::Frame { tiles, scroll, .. }] = out.as_slice() else {
            panic!("{out:?}");
        };
        assert_eq!(scroll.y, 100 * 64);
        let pos: Vec<_> = tiles.as_slice().iter().map(|t| (t.x, t.y)).collect();
        assert_eq!(pos, [(0, 256), (256, 256)]);
        // Scroll to 400: row 512 needs tiles but none are free.
        let out = host.handle(ToRenderer::ScrollTo(IpcPoint { x: 0, y: 400 * 64 }), &mem);
        let [FromRenderer::Frame { tiles, .. }] = out.as_slice() else {
            panic!("{out:?}");
        };
        assert!(tiles.as_slice().is_empty());
        // The browser releases row 0; the owed tiles are drawn.
        let first: Vec<TileId> = host
            .shown
            .iter()
            .filter(|((_, y), _)| *y == 0)
            .map(|(_, (t, _))| *t)
            .collect();
        let out = host.handle(
            ToRenderer::TilesReleased(BoundedVec::new(first).unwrap_or_default()),
            &mem,
        );
        let [FromRenderer::Frame { tiles, .. }] = out.as_slice() else {
            panic!("{out:?}");
        };
        let pos: Vec<_> = tiles.as_slice().iter().map(|t| (t.x, t.y)).collect();
        assert_eq!(pos, [(0, 512), (256, 512)]);
    }

    #[test]
    fn a_repaint_short_of_tiles_finishes_after_release() {
        let mem = Mem::default();
        let mut host = RendererHost::new(BuildId::default());
        // Two tiles visible, three granted: a full repaint cannot draw both at once.
        start(&mut host, &mem, 3);
        let red = "<body style='margin:0;background:#f00'>";
        let out = navigate(&mut host, &mem, "https://a.test/", red);
        let Some(FromRenderer::Frame { tiles, .. }) = out.get(1) else {
            panic!("{out:?}");
        };
        // What the browser holds, by position.
        let mut held: BTreeMap<(i32, i32), TileId> = tiles
            .as_slice()
            .iter()
            .map(|t| ((t.x, t.y), t.tile))
            .collect();
        let green = "<body style='margin:0;background:#0f0'>";
        let mut out = navigate(&mut host, &mem, "https://a.test/2", green);
        for _ in 0..4 {
            let mut released = Vec::new();
            for m in &out {
                if let FromRenderer::Frame { tiles, .. } = m {
                    for t in tiles.as_slice() {
                        if let Some(old) = held.insert((t.x, t.y), t.tile) {
                            released.push(old);
                        }
                    }
                }
            }
            if released.is_empty() {
                break;
            }
            out = host.handle(
                ToRenderer::TilesReleased(BoundedVec::new(released).unwrap_or_default()),
                &mem,
            );
        }
        assert_eq!(held.len(), 2);
        for (pos, t) in &held {
            assert_eq!(mem.tiles.borrow()[&t.0][0], 0xFF00_FF00, "tile at {pos:?}");
        }
    }

    #[test]
    fn lifecycle_set_before_the_page_applies_to_it() {
        let mem = Mem::default();
        let mut host = RendererHost::new(BuildId::default());
        start(&mut host, &mem, 8);
        host.handle(ToRenderer::SetLifecycle(Lifecycle::Background), &mem);
        let out = navigate(&mut host, &mem, "https://a.test/", "x");
        assert!(matches!(
            out.as_slice(),
            [FromRenderer::DidCommitNavigation { .. }]
        ));
        assert_eq!(
            host.page().and_then(Page::lifecycle),
            Some(Lifecycle::Background)
        );
    }

    #[test]
    fn begin_frame_advances_animations_and_reports_animating() {
        let mem = Mem::default();
        let mut host = RendererHost::new(BuildId::default());
        start(&mut host, &mem, 16);
        let html = "<style>@keyframes c{from{background:#f00}to{background:#00f}}                    body{margin:0;animation:c 100ms linear}</style>";
        let out = navigate(&mut host, &mem, "https://a.test/", html);
        assert!(
            matches!(out.last(), Some(FromRenderer::Animating(true))),
            "{out:?}"
        );
        // Every BeginFrame is answered; a changed style draws a frame.
        let out = host.handle(ToRenderer::BeginFrame { time_ms: 1000 }, &mem);
        assert!(
            matches!(out.as_slice(), [FromRenderer::Animating(true)]),
            "{out:?}"
        );
        let out = host.handle(ToRenderer::BeginFrame { time_ms: 1050 }, &mem);
        assert!(
            matches!(
                out.as_slice(),
                [FromRenderer::Frame { .. }, FromRenderer::Animating(true)]
            ),
            "{out:?}"
        );
        let out = host.handle(ToRenderer::BeginFrame { time_ms: 1200 }, &mem);
        assert!(
            matches!(
                out.as_slice(),
                [FromRenderer::Frame { .. }, FromRenderer::Animating(false)]
            ),
            "{out:?}"
        );
        // Not animating: other messages say nothing more about it.
        let out = host.handle(ToRenderer::ScrollTo(IpcPoint { x: 0, y: 0 }), &mem);
        assert!(!out.iter().any(|m| matches!(m, FromRenderer::Animating(_))));
    }

    #[test]
    fn hidden_pages_do_not_animate() {
        let mem = Mem::default();
        let mut host = RendererHost::new(BuildId::default());
        start(&mut host, &mem, 16);
        let html = "<style>@keyframes c{to{background:#00f}}body{animation:c 1s infinite}</style>";
        navigate(&mut host, &mem, "https://a.test/", html);
        let out = host.handle(ToRenderer::SetLifecycle(Lifecycle::Background), &mem);
        assert!(
            matches!(out.as_slice(), [FromRenderer::Animating(false)]),
            "{out:?}"
        );
        let out = host.handle(ToRenderer::SetLifecycle(Lifecycle::Active), &mem);
        assert!(
            matches!(out.last(), Some(FromRenderer::Animating(true))),
            "{out:?}"
        );
    }

    #[test]
    fn background_pages_do_not_draw() {
        let mem = Mem::default();
        let mut host = RendererHost::new(BuildId::default());
        start(&mut host, &mem, 8);
        navigate(&mut host, &mem, "https://a.test/", "x");
        host.handle(ToRenderer::SetLifecycle(Lifecycle::Background), &mem);
        let out = host.handle(
            ToRenderer::Resize {
                width: 400,
                height: 200,
                scale_64: 64,
            },
            &mem,
        );
        assert!(out.is_empty());
        let out = host.handle(ToRenderer::SetLifecycle(Lifecycle::Active), &mem);
        assert!(matches!(out.as_slice(), [FromRenderer::Frame { .. }]));
    }

    /// A 2×2 GIF: red, green / blue, white.
    fn gif_2x2() -> Vec<u8> {
        let mut g = b"GIF89a".to_vec();
        g.extend_from_slice(&[2, 0, 2, 0, 0x81, 0, 0]);
        g.extend_from_slice(&[255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255]);
        g.extend_from_slice(&[0x2C, 0, 0, 0, 0, 2, 0, 2, 0, 0, 2]);
        // LZW (min code 2) of indices 0 1 2 3: clear(4) 0 1 2 3 end(5), 3-bit codes.
        let (mut acc, mut n, mut bytes) = (0u32, 0, Vec::new());
        for c in [4u32, 0, 1, 2, 3, 5] {
            acc |= c << n;
            n += 3;
            while n >= 8 {
                bytes.push(acc as u8);
                acc >>= 8;
                n -= 8;
            }
        }
        if n > 0 {
            bytes.push(acc as u8);
        }
        g.push(bytes.len() as u8);
        g.extend_from_slice(&bytes);
        g.extend_from_slice(&[0, 0x3B]);
        g
    }

    fn image_data(req: ReqId) -> ToRenderer {
        ToRenderer::ResourceData {
            req,
            meta: meta("https://a.test/i.gif"),
            bytes: Bytes::Inline(BoundedVec::new(gif_2x2()).unwrap_or_default()),
        }
    }

    #[test]
    fn an_image_body_becomes_an_image_document_without_a_second_fetch() {
        let mem = Mem::default();
        let mut host = RendererHost::new(BuildId::default());
        start(&mut host, &mem, 16);
        let mut m = meta("https://a.test/pics/dot.gif#x");
        m.mime = BoundedString::truncated("image/gif");
        host.handle(
            ToRenderer::Navigate {
                nav: NavId(5),
                meta: m,
                body: BodyId(9),
            },
            &mem,
        );
        host.handle(chunk(9, &gif_2x2()), &mem);
        let out = host.handle(ToRenderer::BodyEnd { body: BodyId(9) }, &mem);
        assert!(
            !out.iter()
                .any(|m| matches!(m, FromRenderer::RequestResource { .. })),
            "{out:?}"
        );
        let Some(FromRenderer::DidCommitNavigation { title, .. }) = out.first() else {
            panic!("{out:?}");
        };
        assert_eq!(title.as_str(), "dot.gif (GIF image, 2 \u{d7} 2 pixels)");
        let page = host.page().expect("page");
        assert_eq!(page.images().decoded_bytes(), 16);
        assert_eq!(page.images().outstanding(), 0);
        // The 2 × 2 image is centred in the 300 × 200 viewport.
        let items = page.image_items(0, 0);
        let [resincore_paint::Item::Image { dest, .. }] = items.as_slice() else {
            panic!("{items:?}");
        };
        let px = resincore_layout::PX;
        assert_eq!((dest.x / px, dest.y / px), (149, 99), "{dest:?}");
        assert_eq!((dest.width / px, dest.height / px), (2, 2));
    }

    #[test]
    fn an_undecodable_image_document_still_commits() {
        let mem = Mem::default();
        let mut host = RendererHost::new(BuildId::default());
        start(&mut host, &mem, 16);
        let mut m = meta("https://a.test/bad.png");
        m.mime = BoundedString::truncated("image/png");
        host.handle(
            ToRenderer::Navigate {
                nav: NavId(5),
                meta: m,
                body: BodyId(9),
            },
            &mem,
        );
        host.handle(chunk(9, b"\x89PNG\r\n\x1a\ngarbage"), &mem);
        let out = host.handle(ToRenderer::BodyEnd { body: BodyId(9) }, &mem);
        let Some(FromRenderer::DidCommitNavigation { title, .. }) = out.first() else {
            panic!("{out:?}");
        };
        assert_eq!(title.as_str(), "bad.png");
        let page = host.page().expect("page");
        assert_eq!(page.images().decoded_bytes(), 0);
        assert_eq!(page.images().outstanding(), 0);
    }

    #[test]
    fn freezing_drops_caches_and_thawing_asks_for_images_again() {
        let mem = Mem::default();
        let mut host = RendererHost::new(BuildId::default());
        start(&mut host, &mem, 16);
        let html = "<body style=margin:0><img src=i.gif width=40 height=40><p>Text ไทย";
        let out = navigate(&mut host, &mem, "https://a.test/", html);
        let Some(FromRenderer::RequestResource { req, .. }) = out
            .iter()
            .find(|m| matches!(m, FromRenderer::RequestResource { .. }))
        else {
            panic!("{out:?}");
        };
        let out = host.handle(image_data(*req), &mem);
        assert!(
            matches!(out.as_slice(), [FromRenderer::Frame { .. }]),
            "{out:?}"
        );
        let page = host.page().expect("page");
        assert!(page.images().decoded_bytes() > 0);
        let height = page.content_height();

        host.handle(ToRenderer::SetLifecycle(Lifecycle::Background), &mem);
        let out = host.handle(ToRenderer::SetLifecycle(Lifecycle::Frozen), &mem);
        assert!(out.is_empty(), "{out:?}");
        let page = host.page().expect("page");
        assert_eq!(page.images().decoded_bytes(), 0);
        assert_eq!(page.content_height(), height, "layout keeps the image size");
        assert_eq!(page.lifecycle(), Some(Lifecycle::Frozen));
        assert_eq!(host.stats().freezes, 1);
        // Frozen: nothing is drawn.
        let out = host.handle(
            ToRenderer::Resize {
                width: 320,
                height: 200,
                scale_64: 64,
            },
            &mem,
        );
        assert!(out.is_empty(), "{out:?}");
        // Freezing again changes nothing.
        host.handle(ToRenderer::SetLifecycle(Lifecycle::Frozen), &mem);
        assert_eq!(host.stats().freezes, 1);

        let out = host.handle(ToRenderer::SetLifecycle(Lifecycle::Active), &mem);
        let Some(FromRenderer::RequestResource { req, url, .. }) = out.first() else {
            panic!("{out:?}");
        };
        assert_eq!(url.as_str(), "https://a.test/i.gif");
        assert!(
            matches!(out.get(1), Some(FromRenderer::Frame { .. })),
            "{out:?}"
        );
        let out = host.handle(image_data(*req), &mem);
        assert!(
            matches!(out.as_slice(), [FromRenderer::Frame { .. }]),
            "{out:?}"
        );
        assert!(host.page().expect("page").images().decoded_bytes() > 0);
    }

    #[test]
    fn input_reaches_the_page_and_large_bodies_use_regions() {
        let mem = Mem::default();
        let mut host = RendererHost::new(BuildId::default());
        start(&mut host, &mem, 8);
        // A body larger than one inline chunk, through a region.
        let mut html = String::from("<title>big</title><!--");
        html.push_str(&"x".repeat(100_000));
        html.push_str("--><div style=height:900px>");
        let shm = mem.put_bytes(html.as_bytes()).expect("region");
        host.handle(
            ToRenderer::Navigate {
                nav: NavId(1),
                meta: meta("https://a.test/"),
                body: BodyId(2),
            },
            &mem,
        );
        host.handle(
            ToRenderer::BodyChunk {
                body: BodyId(2),
                bytes: Bytes::Shared {
                    shm,
                    len: html.len() as u32,
                },
            },
            &mem,
        );
        let out = host.handle(ToRenderer::BodyEnd { body: BodyId(2) }, &mem);
        assert!(matches!(out.first(),
            Some(FromRenderer::DidCommitNavigation { title, .. }) if title.as_str() == "big"));
        host.handle(
            ToRenderer::Input(InputEvent::PointerDown {
                pos: IpcPoint { x: 640, y: 640 },
                button: MouseButton::Primary,
                click_count: 1,
                mods: Modifiers::default(),
            }),
            &mem,
        );
        assert_eq!(host.stats().inputs, 1);
        assert!(host.page().is_some_and(|p| p.content_height() > 200));
    }

    #[test]
    fn outputs_convert_to_messages() {
        let nav = convert_output(PageOutput::Navigate {
            url: "https://b.test/x".into(),
            method: NavMethod::Get,
            body: None,
            disposition: Disposition::NewTab,
            user_gesture: true,
        });
        assert!(
            matches!(nav, Some(FromRenderer::RequestNavigation { url, disposition: Disposition::NewTab, .. })
            if url.as_str() == "https://b.test/x")
        );
        assert!(
            convert_output(PageOutput::Navigate {
                url: "x".repeat(9000),
                method: NavMethod::Get,
                body: None,
                disposition: Disposition::CurrentTab,
                user_gesture: true,
            })
            .is_none()
        );
        assert_eq!(
            convert_output(PageOutput::Cursor(CursorKind::Pointer)),
            Some(FromRenderer::CursorChanged(CursorKind::Pointer))
        );
        assert!(matches!(
            convert_output(PageOutput::ImeCaret(Some(PxRect::new(1, 2, 3, 4)))),
            Some(FromRenderer::ImeCaret(Some(IpcRect {
                x: 64,
                y: 128,
                width: 192,
                height: 256
            })))
        ));
        assert!(convert_output(PageOutput::Redraw(PxRect::default())).is_none());
    }

    #[test]
    fn garbage_order_does_not_panic() {
        let mem = Mem::default();
        let mut host = RendererHost::new(BuildId::default());
        host.handle(ToRenderer::BodyEnd { body: BodyId(1) }, &mem);
        host.handle(chunk(3, b"<p>x"), &mem);
        host.handle(ToRenderer::ScrollTo(IpcPoint { x: -5, y: i32::MIN }), &mem);
        host.handle(
            ToRenderer::ResourceFailed {
                req: ReqId(77),
                error: ResourceError::Blocked,
            },
            &mem,
        );
        host.handle(
            ToRenderer::Resize {
                width: 0,
                height: u32::MAX,
                scale_64: 0,
            },
            &mem,
        );
        host.handle(ToRenderer::Shutdown, &mem);
        assert!(
            host.handle(
                ToRenderer::Hello {
                    build: BuildId::default(),
                    renderer: RendererId(0),
                    site: None
                },
                &mem
            )
            .is_empty()
        );
    }

    /// The answer to script request `req`.
    fn script_data(req: ReqId, src: &str) -> ToRenderer {
        ToRenderer::ResourceData {
            req,
            meta: ResponseMeta {
                status: 200,
                url: IpcUrl::new("https://a.test/x.js").unwrap_or_default(),
                mime: BoundedString::truncated("text/javascript"),
                charset: None,
            },
            bytes: Bytes::Inline(BoundedVec::new(src.as_bytes().to_vec()).unwrap_or_default()),
        }
    }

    #[test]
    fn stop_script_ends_an_endless_loop_and_turns_script_off() {
        let watch = crate::watch::ScriptWatch::new();
        let mem = Mem {
            watch: Some(watch.clone()),
            ..Mem::default()
        };
        let mut host = RendererHost::new(BuildId([7; 32]));
        start(&mut host, &mem, 16);
        assert_eq!(watch.count() % 2, 0);
        // The browser's side: the same busy count seen twice → press "stop script".
        let browser = {
            let watch = watch.clone();
            std::thread::spawn(move || {
                let mut last = None;
                for _ in 0..400 {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                    let n = watch.count();
                    if n % 2 == 1 && last == Some(n) {
                        watch.request_stop();
                        return true;
                    }
                    last = Some(n);
                }
                false
            })
        };
        navigate(
            &mut host,
            &mem,
            "https://a.test/",
            "<title>t</title><script>window.x = 1; while (true) {}</script>             <script>window.y = 2;</script>",
        );
        assert!(browser.join().unwrap_or(false));
        assert_eq!(watch.count() % 2, 0);
        assert!(!watch.stop_requested());
        // The page keeps its document but runs no script until it is loaded again.
        assert_eq!(page_eval(&mut host, "typeof y"), "");
        let out = navigate(&mut host, &mem, "https://a.test/", "<script>1</script>");
        assert!(!out.is_empty());
        assert_eq!(page_eval(&mut host, "1 + 1"), "2");
    }

    fn script_requests(out: &[FromRenderer]) -> Vec<(ReqId, String)> {
        out.iter()
            .filter_map(|m| match m {
                FromRenderer::RequestResource {
                    req,
                    url,
                    kind: ResourceKind::Script | ResourceKind::ModuleScript,
                } => Some((*req, url.as_str().to_owned())),
                _ => None,
            })
            .collect()
    }

    /// Evaluate `src` in the committed page's realm.
    fn page_eval(host: &mut RendererHost, src: &str) -> String {
        let (Some(s), Some(p)) = (host.js.as_mut(), host.page.as_mut()) else {
            return String::new();
        };
        s.js.with_document(&mut p.doc, |r| match r.eval(src) {
            Ok(v) => r.runtime().display(v),
            Err(e) => format!("{e:?}"),
        })
        .unwrap_or_default()
    }

    #[test]
    fn static_pages_make_no_realm() {
        let mem = Mem::default();
        let mut host = RendererHost::new(BuildId::default());
        start(&mut host, &mem, 16);
        let out = navigate(
            &mut host,
            &mem,
            "https://a.test/",
            "<p>static<script type=application/json>{\"a\":1}</script>",
        );
        assert!(
            out.iter()
                .any(|m| matches!(m, FromRenderer::DidCommitNavigation { .. }))
        );
        assert!(!out.iter().any(|m| matches!(m, FromRenderer::WakeAfter(_))));
        assert!(host.event_loop().is_some_and(|l| !l.has_realm()));
    }

    #[test]
    fn scripts_run_in_spec_order() {
        let mem = Mem::default();
        let mut host = RendererHost::new(BuildId::default());
        start(&mut host, &mem, 16);
        let html = "<!doctype html><title>t</title>\
            <script>var log = ['inline1:' + document.readyState];\
              document.addEventListener('DOMContentLoaded', function () { log.push('dcl'); });\
              window.addEventListener('load', function () { log.push('load:' + document.readyState); });</script>\
            <script defer src=d.js></script>\
            <script async src=a.js></script>\
            <script src=b.js></script>\
            <script>log.push('inline2:' + (typeof fromB))</script>\
            <script type=module>log.push('module')</script>\
            <p id=x>body</p>";
        let out = navigate(&mut host, &mem, "https://a.test/", html);
        // The preload scanner asked for all three before the parser reached them.
        let reqs = script_requests(&out);
        let urls: Vec<&str> = reqs.iter().map(|(_, u)| u.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://a.test/d.js",
                "https://a.test/a.js",
                "https://a.test/b.js"
            ]
        );
        assert!(
            !out.iter()
                .any(|m| matches!(m, FromRenderer::DidCommitNavigation { .. }))
        );
        // The deferred one arrives first but waits for parsing.
        host.handle(
            script_data(
                reqs[0].0,
                "log.push('defer:' + !!document.getElementById('x'))",
            ),
            &mem,
        );
        let out = host.handle(
            script_data(reqs[2].0, "var fromB = 1; log.push('blocking')"),
            &mem,
        );
        assert!(
            out.iter()
                .any(|m| matches!(m, FromRenderer::DidCommitNavigation { .. }))
        );
        // `load` waits for the async script.
        assert_eq!(
            page_eval(&mut host, "log.join()"),
            "inline1:loading,blocking,inline2:number,defer:true,module,dcl"
        );
        host.handle(script_data(reqs[1].0, "log.push('async')"), &mem);
        assert_eq!(
            page_eval(&mut host, "log.join()"),
            "inline1:loading,blocking,inline2:number,defer:true,module,dcl,async,load:complete"
        );
    }

    #[test]
    fn module_scripts_load_their_imports() {
        let mem = Mem::default();
        let mut host = RendererHost::new(BuildId::default());
        start(&mut host, &mem, 16);
        let html = "<!doctype html><title>t</title><div id=root></div>            <script type=module src=/assets/index.js></script>            <script type=module>import { n } from './assets/dep.js'; window.inline = n;</script>";
        let out = navigate(&mut host, &mem, "https://a.test/app/", html);
        let reqs = script_requests(&out);
        assert_eq!(reqs.len(), 1, "{reqs:?}");
        assert_eq!(reqs[0].1, "https://a.test/assets/index.js");
        let out = host.handle(
            script_data(
                reqs[0].0,
                "import { n } from './dep.js';                  document.getElementById('root').textContent = 'n=' + n + ' ' + import.meta.url;",
            ),
            &mem,
        );
        // Each module resolves `dep.js` against its own URL: `/assets/dep.js` for the external
        // one, `/app/assets/dep.js` for the inline one (under the document `/app/`).
        let reqs = script_requests(&out);
        let urls: Vec<&str> = reqs.iter().map(|(_, u)| u.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://a.test/assets/dep.js",
                "https://a.test/app/assets/dep.js"
            ]
        );
        // Module requests are CORS requests of their own kind.
        assert!(out.iter().any(|m| matches!(
            m,
            FromRenderer::RequestResource {
                kind: ResourceKind::ModuleScript,
                ..
            }
        )));
        host.handle(script_data(reqs[0].0, "export const n = 7;"), &mem);
        // A module served with a type that is not JavaScript fails to load.
        let mut html = script_data(reqs[1].0, "export const n = 8;");
        if let ToRenderer::ResourceData { meta, .. } = &mut html {
            meta.mime = BoundedString::truncated("text/html");
        }
        host.handle(html, &mem);
        assert_eq!(
            page_eval(
                &mut host,
                "document.getElementById('root').textContent + ',' + typeof inline"
            ),
            "n=7 https://a.test/assets/index.js,undefined"
        );
    }

    #[test]
    fn timers_wake_the_renderer_and_mutations_relayout() {
        let mem = Mem::default();
        let mut host = RendererHost::new(BuildId::default());
        start(&mut host, &mem, 16);
        let html = "<title id=t>before</title><p id=x>a</p>\
            <script>setTimeout(function () {\
              document.getElementById('t').textContent = 'after';\
              document.getElementById('x').textContent = 'a much longer paragraph than before';\
            }, 0)</script>";
        let out = navigate(&mut host, &mem, "https://a.test/", html);
        assert!(
            matches!(
                out.iter().find(|m| matches!(m, FromRenderer::WakeAfter(_))),
                Some(FromRenderer::WakeAfter(Some(0)))
            ),
            "{out:?}"
        );
        let out = host.handle(ToRenderer::Wake, &mem);
        assert!(
            out.iter()
                .any(|m| matches!(m, FromRenderer::TitleChanged(t) if t.as_str() == "after")),
            "{out:?}"
        );
        assert!(out.iter().any(|m| matches!(m, FromRenderer::Frame { .. })));
        // The browser forgot the wake it sent; nothing else waits.
        assert!(!out.iter().any(|m| matches!(m, FromRenderer::WakeAfter(_))));
        assert_eq!(host.event_loop().map(|l| l.stats().timers), Some(1));
    }

    #[test]
    fn animation_frames_ride_begin_frame() {
        let mem = Mem::default();
        let mut host = RendererHost::new(BuildId::default());
        start(&mut host, &mem, 16);
        let html = "<script>var frames = 0; function f(t) { if (++frames < 2) requestAnimationFrame(f); }\
            requestAnimationFrame(f);</script>";
        let out = navigate(&mut host, &mem, "https://a.test/", html);
        assert!(
            matches!(out.last(), Some(FromRenderer::Animating(true))),
            "{out:?}"
        );
        let out = host.handle(ToRenderer::BeginFrame { time_ms: 16 }, &mem);
        assert!(matches!(out.last(), Some(FromRenderer::Animating(true))));
        let out = host.handle(ToRenderer::BeginFrame { time_ms: 32 }, &mem);
        assert!(matches!(out.last(), Some(FromRenderer::Animating(false))));
        assert_eq!(page_eval(&mut host, "frames"), "2");
        // Background pages get no frames.
        host.handle(ToRenderer::SetLifecycle(Lifecycle::Background), &mem);
        page_eval(&mut host, "requestAnimationFrame(f)");
        let out = host.handle(ToRenderer::ScrollTo(IpcPoint { x: 0, y: 0 }), &mem);
        assert!(
            !out.iter()
                .any(|m| matches!(m, FromRenderer::Animating(true)))
        );
    }

    #[test]
    fn script_inserted_scripts_load_and_see_current_script() {
        let mem = Mem::default();
        let mut host = RendererHost::new(BuildId::default());
        start(&mut host, &mem, 16);
        let html = "<!doctype html><title>t</title>\
            <script id=p>var log = ['p:' + document.currentScript.id];\
              var s = document.createElement('script'); s.id = 'dyn'; s.src = 'dyn.js';\
              s.addEventListener('load', function () { log.push('load:' + document.currentScript); });\
              document.head.appendChild(s);\
              var bad = document.createElement('script'); bad.src = 'bad.js';\
              bad.addEventListener('error', function () { log.push('error'); });\
              document.head.appendChild(bad);\
              var i = document.createElement('script'); i.id = 'inl';\
              i.textContent = \"log.push('inline:' + document.currentScript.id)\";\
              document.head.appendChild(i);\
              log.push('after:' + document.currentScript.id);\
              window.addEventListener('load', function () { log.push('winload'); });</script>\
            <p>x</p>";
        let out = navigate(&mut host, &mem, "https://a.test/", html);
        let reqs = script_requests(&out);
        let urls: Vec<&str> = reqs.iter().map(|(_, u)| u.as_str()).collect();
        assert_eq!(urls, ["https://a.test/dyn.js", "https://a.test/bad.js"]);
        assert_eq!(page_eval(&mut host, "log.join()"), "p:p,inline:inl,after:p");
        host.handle(
            script_data(reqs[0].0, "log.push('dyn:' + document.currentScript.id)"),
            &mem,
        );
        assert_eq!(
            page_eval(&mut host, "log.join()"),
            "p:p,inline:inl,after:p,dyn:dyn,load:null"
        );
        // `load` waits for the last script-inserted script.
        host.handle(
            ToRenderer::ResourceFailed {
                req: reqs[1].0,
                error: ResourceError::Network,
            },
            &mem,
        );
        assert_eq!(
            page_eval(&mut host, "log.join()"),
            "p:p,inline:inl,after:p,dyn:dyn,load:null,error,winload"
        );
    }

    #[test]
    fn script_requests_reach_the_browser_and_fetch_answers_come_back() {
        let mem = Mem::default();
        let mut host = RendererHost::new(BuildId::default());
        start(&mut host, &mem, 16);
        let html = "<!doctype html><title>t</title><script>var log = [];              fetch('/api?q=1', {method: 'POST', body: 'hi', headers: {'X-A': '1'}})                .then(function (r) { log.push(r.status + ':' + r.headers.get('x-b') + ':' + r.url);                  return r.text(); })                .then(function (t) { log.push(t); }, function (e) { log.push('err:' + e.name); });              log.push(localStorage.getItem('pre') + '|' + document.cookie);              localStorage.setItem('k', 'v'); document.cookie = 'a=1';              history.pushState({n: 1}, '', '/next');</script>";
        host.handle(
            ToRenderer::Navigate {
                nav: NavId(5),
                meta: meta("https://a.test/"),
                body: BodyId(9),
            },
            &mem,
        );
        let items = resincore_ipc::renderer::encode_storage(&[("pre".into(), "P".into())]);
        host.handle(
            ToRenderer::Storage {
                session: false,
                items: Bytes::Inline(BoundedVec::new(items).unwrap_or_default()),
            },
            &mem,
        );
        host.handle(ToRenderer::Cookies(BoundedString::truncated("c=3")), &mem);
        host.handle(ToRenderer::HistoryLength(4), &mem);
        host.handle(chunk(9, html.as_bytes()), &mem);
        let out = host.handle(ToRenderer::BodyEnd { body: BodyId(9) }, &mem);
        let fetch = out.iter().find_map(|m| match m {
            FromRenderer::Fetch {
                req,
                url,
                method,
                headers,
                body,
                ..
            } => Some((
                *req,
                url.as_str(),
                *method,
                headers.as_slice(),
                body.as_ref(),
            )),
            _ => None,
        });
        let Some((req, url, method, headers, body)) = fetch else {
            panic!("no fetch in {out:?}");
        };
        assert_eq!(url, "https://a.test/api?q=1");
        assert_eq!(method, resincore_ipc::net::NetMethod::Post);
        assert!(
            headers
                .iter()
                .any(|(k, v)| k.as_str() == "x-a" && v.as_str() == "1")
        );
        assert_eq!(body.map(|b| b.as_slice()), Some(&b"hi"[..]));
        assert!(
            out.iter()
                .any(|m| matches!(m, FromRenderer::SetCookie(c) if c.as_str() == "a=1"))
        );
        assert!(out.iter().any(|m| matches!(m,
            FromRenderer::StorageChanged { session: false, edit: resincore_ipc::renderer::StorageEdit::Set { key, value } }
            if key.as_str() == "k" && value.as_str() == "v")));
        // `pushState` while loading adds an entry after the commit.
        let commit = out
            .iter()
            .position(|m| matches!(m, FromRenderer::DidCommitNavigation { .. }));
        let moved = out.iter().position(|m| matches!(m,
            FromRenderer::UrlChanged { url, replace: false } if url.as_str() == "https://a.test/next"));
        assert!(commit.is_some() && moved > commit, "{out:?}");
        assert_eq!(page_eval(&mut host, "log.join()"), "P|c=3");
        assert_eq!(
            page_eval(&mut host, "history.length + document.cookie"),
            "5c=3; a=1"
        );
        // The answer.
        host.handle(
            ToRenderer::FetchHead {
                req,
                status: 201,
                status_text: BoundedString::truncated("Created"),
                headers: BoundedVec::new(vec![(
                    BoundedString::truncated("x-b"),
                    BoundedString::truncated("yes"),
                )])
                .unwrap_or_default(),
                redirected: false,
                opaque: false,
            },
            &mem,
        );
        host.handle(
            ToRenderer::ResourceData {
                req,
                meta: meta("https://a.test/api?q=1"),
                bytes: Bytes::Inline(BoundedVec::new(b"body".to_vec()).unwrap_or_default()),
            },
            &mem,
        );
        assert_eq!(
            page_eval(&mut host, "log.join()"),
            "P|c=3,201:yes:https://a.test/api?q=1,body"
        );
        // A failed fetch rejects with a `TypeError`.
        page_eval(
            &mut host,
            "fetch('/gone').catch(function (e) { log.push(e.name); })",
        );
        let out = host.handle(ToRenderer::Wake, &mem);
        let req = out.iter().find_map(|m| match m {
            FromRenderer::Fetch { req, .. } => Some(*req),
            _ => None,
        });
        let req = req.unwrap_or_else(|| panic!("no fetch in {out:?}"));
        host.handle(
            ToRenderer::ResourceFailed {
                req,
                error: ResourceError::Network,
            },
            &mem,
        );
        assert!(page_eval(&mut host, "log.join()").ends_with(",body,TypeError"));
        // `pushState` after the commit tells the browser; another origin throws.
        page_eval(&mut host, "history.pushState(null, '', '/p2')");
        let out = host.handle(ToRenderer::Wake, &mem);
        assert!(out.iter().any(|m| matches!(m,
            FromRenderer::UrlChanged { url, replace: false } if url.as_str() == "https://a.test/p2")));
        assert_eq!(host.url(), Some("https://a.test/p2"));
        assert_eq!(
            page_eval(
                &mut host,
                "try { history.pushState(null, '', 'https://b.test/'); 'no' } catch (e) { e.name }"
            ),
            "SecurityError"
        );
    }

    #[test]
    fn submissions_fire_a_cancelable_submit_event() {
        let mem = Mem::default();
        let mut host = RendererHost::new(BuildId::default());
        start(&mut host, &mem, 16);
        let html = "<!doctype html><form id=f action=/go><input name=q value=x>            <button id=b>go</button></form><script>var log = [];            document.addEventListener('submit', function (e) {              log.push('submit:' + e.target.id + ':' + e.cancelable);              if (window.block) e.preventDefault(); });</script>";
        navigate(&mut host, &mem, "https://a.test/", html);
        let navigations = |out: &[FromRenderer]| -> Vec<String> {
            out.iter()
                .filter_map(|m| match m {
                    FromRenderer::RequestNavigation { url, .. } => Some(url.as_str().to_owned()),
                    _ => None,
                })
                .collect()
        };
        // Cancelled: no navigation.
        page_eval(
            &mut host,
            "window.block = true; document.getElementById('b').click()",
        );
        let out = host.handle(ToRenderer::Wake, &mem);
        assert!(navigations(&out).is_empty(), "{out:?}");
        assert_eq!(page_eval(&mut host, "log.join()"), "submit:f:true");
        page_eval(&mut host, "document.getElementById('f').requestSubmit()");
        let out = host.handle(ToRenderer::Wake, &mem);
        assert!(navigations(&out).is_empty(), "{out:?}");
        // Allowed: the form submits.
        page_eval(
            &mut host,
            "window.block = false; document.getElementById('b').click()",
        );
        let out = host.handle(ToRenderer::Wake, &mem);
        assert_eq!(
            navigations(&out),
            ["https://a.test/go?q=x"],
            "{out:?} {}",
            page_eval(&mut host, "log.join()")
        );
        // `submit()` fires no event.
        page_eval(&mut host, "log = []; document.getElementById('f').submit()");
        let out = host.handle(ToRenderer::Wake, &mem);
        assert_eq!(navigations(&out), ["https://a.test/go?q=x"]);
        assert_eq!(page_eval(&mut host, "log.length"), "0");
    }

    #[test]
    fn input_fires_trusted_dom_events() {
        let mem = Mem::default();
        let mut host = RendererHost::new(BuildId::default());
        start(&mut host, &mem, 16);
        let html = "<!doctype html><body style='margin:0'>\
            <input id=c type=checkbox style='position:absolute;left:0;top:0;width:40px;height:40px;margin:0'>\
            <input id=t style='position:absolute;left:0;top:100px;width:200px;height:30px;margin:0'>\
            <script>var log = [];\
              var c = document.getElementById('c'), t = document.getElementById('t');\
              document.addEventListener('mousedown', function (e) { log.push('md:' + e.target.id + ':' + e.clientX); });\
              c.addEventListener('click', function (e) {\
                log.push('click:' + c.checked + ':' + e.isTrusted);\
                if (window.cancel) e.preventDefault(); });\
              c.addEventListener('change', function () { log.push('change:' + c.checked); });\
              t.addEventListener('keydown', function (e) { log.push('kd:' + e.key + ':' + e.keyCode); });\
              t.addEventListener('input', function (e) { log.push('input:' + t.value + ':' + e.data); });\
              t.addEventListener('focus', function () { log.push('focus'); });</script>";
        navigate(&mut host, &mem, "https://a.test/", html);
        let at = |x: i32, y: i32| IpcPoint {
            x: x * 64,
            y: y * 64,
        };
        let click = |host: &mut RendererHost, x: i32, y: i32| {
            host.handle(
                ToRenderer::Input(InputEvent::PointerDown {
                    pos: at(x, y),
                    button: MouseButton::Primary,
                    click_count: 1,
                    mods: Modifiers::default(),
                }),
                &mem,
            );
            host.handle(
                ToRenderer::Input(InputEvent::PointerUp {
                    pos: at(x, y),
                    button: MouseButton::Primary,
                    mods: Modifiers::default(),
                }),
                &mem,
            );
        };
        click(&mut host, 10, 10);
        assert_eq!(
            page_eval(&mut host, "log.join()"),
            "md:c:10,click:true:true,change:true"
        );
        // A canceled click puts the old state back and skips the toggle.
        page_eval(&mut host, "log = []; window.cancel = true");
        click(&mut host, 10, 10);
        assert_eq!(
            page_eval(&mut host, "log.join() + '|' + c.checked"),
            "md:c:10,click:false:true|true"
        );
        assert_eq!(
            host.page.as_mut().and_then(|p| {
                let c = p.focused();
                c.and_then(|n| p.control_checked(n))
            }),
            Some(true)
        );
        page_eval(&mut host, "log = []");
        click(&mut host, 20, 110);
        host.handle(
            ToRenderer::Input(InputEvent::KeyDown {
                key: Key::Character(BoundedString::truncated("a")),
                repeat: false,
                mods: Modifiers::default(),
            }),
            &mem,
        );
        host.handle(
            ToRenderer::Input(InputEvent::Text(BoundedString::truncated("a"))),
            &mem,
        );
        assert_eq!(
            page_eval(
                &mut host,
                "log.join() + '|' + (document.activeElement === t)"
            ),
            "md:t:20,focus,kd:a:65,input:a:a|true"
        );
        // Script writes reach the page's control.
        page_eval(&mut host, "t.value = 'xyz'");
        host.handle(ToRenderer::Wake, &mem);
        let t = host.page.as_mut().and_then(|p| p.focused());
        assert_eq!(
            t.and_then(|n| host.page.as_mut().and_then(|p| p.control_value(n))),
            Some("xyz".to_owned())
        );
    }
}
