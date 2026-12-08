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
use std::collections::{BTreeMap, BTreeSet};

use resincore_common::atoms;
use resincore_dom::{Document, NodeKind};
use resincore_gfx::Canvas;
use resincore_html::{ByteInput, ParseOptions};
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

use crate::media;
use crate::output::PageOutput;
use crate::page::{Page, PxRect, Viewport};
use crate::pdfview::{self, PdfView};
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
/// Most subresource requests outstanding at once (style sheets and the page's own).
pub const MAX_OUTSTANDING: usize = 512;
/// Pixels scrolled per wheel line ([`WheelMode::Line`], one line = 64 units).
pub const LINE_PX: i64 = 18;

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
    /// Parsed at `BodyEnd`.
    doc: Option<Document>,
    sheets: Vec<Sheet>,
    /// The body of an image document, given to the page at commit (it is the page's image).
    image: Option<Vec<u8>>,
    /// An opened PDF (the document is its synthesized view).
    pdf: Option<PdfView>,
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
    /// Lifecycle state the browser set (applied to each committed page).
    lifecycle: Lifecycle,
    /// A frame is owed (scroll moved, tiles missing for lack of free buffers).
    frame_owed: bool,
    /// The last `Animating` value sent (css-animations design §4; ADR 0027).
    animating: bool,
    next_req: u32,
    requests: BTreeMap<ReqId, Pending>,
    stats: HostStats,
    /// The committed page is a PDF view.
    pdf: Option<PdfView>,
    /// The PDF view wants more pages rendered (keeps frames coming, like an animation).
    pdf_more: bool,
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
            lifecycle: Lifecycle::Active,
            frame_owed: false,
            animating: false,
            next_req: 1,
            requests: BTreeMap::new(),
            stats: HostStats::default(),
            pdf: None,
            pdf_more: false,
        }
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
                self.loading = Some(Loading {
                    nav,
                    meta,
                    body,
                    bytes: Vec::new(),
                    doc: None,
                    sheets: Vec::new(),
                    image: None,
                    pdf: None,
                });
            }
            ToRenderer::BodyChunk { body, bytes } => {
                let data = match bytes {
                    Bytes::Inline(v) => Some(v.into_vec()),
                    Bytes::Shared { shm, len } => mem.take_bytes(shm, len),
                };
                if let (Some(l), Some(data)) = (self.loading.as_mut(), data) {
                    if l.body == body && l.doc.is_none() {
                        let room = MAX_DOCUMENT_BYTES.saturating_sub(l.bytes.len());
                        l.bytes.extend_from_slice(&data[..data.len().min(room)]);
                    }
                }
            }
            ToRenderer::BodyEnd { body } => {
                if self
                    .loading
                    .as_ref()
                    .is_some_and(|l| l.body == body && l.doc.is_none())
                {
                    self.parse_and_request(&mut out);
                }
            }
            ToRenderer::ResourceData { req, bytes, .. } => {
                let data = match bytes {
                    Bytes::Inline(v) => Some(v.into_vec()),
                    Bytes::Shared { shm, len } => mem.take_bytes(shm, len),
                };
                let result = data.ok_or(ResourceError::Network);
                self.resource(req, result, &mut out);
            }
            ToRenderer::ResourceFailed { req, error } => self.resource(req, Err(error), &mut out),
            ToRenderer::Resize { width, height, .. } => {
                let vp = Viewport::new(width, height);
                if vp != self.viewport {
                    let width_changed = vp.width != self.viewport.width;
                    self.viewport = vp;
                    if let Some(p) = self.page.as_mut() {
                        p.resize(vp);
                        p.set_root_scroll(p.root_scroll());
                    }
                    if width_changed
                        && let Some(v) = self.pdf.as_mut()
                        && v.fits_width()
                        && v.fit_width(vp.width)
                    {
                        self.rebuild_pdf_page();
                    }
                    self.pdf_more = self.pdf.is_some();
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
                if let Some(p) = self.page.as_mut() {
                    let outputs = p.edit(&cmd);
                    let copy = matches!(cmd, EditCommand::Copy | EditCommand::Cut);
                    let text = copy.then(|| p.selection_text());
                    self.outputs(outputs, &mut out);
                    if let Some(text) = text {
                        out.push(FromRenderer::SelectionText(to_bytes(text.as_bytes(), mem)));
                    }
                }
            }
            ToRenderer::ImeSetComposition { text, cursor } => {
                if let Some(p) = self.page.as_mut() {
                    let outputs = p.ime_set_composition(text.as_str(), cursor);
                    self.outputs(outputs, &mut out);
                }
            }
            ToRenderer::ImeCommit(text) => {
                if let Some(p) = self.page.as_mut() {
                    let outputs = p.ime_commit(text.as_str());
                    self.outputs(outputs, &mut out);
                }
            }
            ToRenderer::BeginFrame { time_ms } => {
                begin_frame = true;
                if let Some(p) = self.page.as_mut() {
                    if p.advance_animations(time_ms) {
                        self.invalidate();
                    }
                }
            }
            ToRenderer::Shutdown => {
                self.shut_down = true;
                self.page = None;
                self.loading = None;
                self.requests.clear();
                return out;
            }
        }
        self.maybe_frame(mem, &mut out);
        // Every `BeginFrame` is answered, so the browser knows when to send the next one.
        let animating = (self.pdf_more || self.page.as_ref().is_some_and(Page::animating))
            && self.lifecycle == Lifecycle::Active;
        if begin_frame || animating != self.animating {
            self.animating = animating;
            out.push(FromRenderer::Animating(animating));
        }
        out
    }

    /// Parse the finished body, then ask for its linked style sheets (or commit at once).
    fn parse_and_request(&mut self, out: &mut Vec<FromRenderer>) {
        let Some(l) = self.loading.as_mut() else {
            return;
        };
        let bytes = std::mem::take(&mut l.bytes);
        let url = Url::parse(l.meta.url.as_str()).ok();
        let doc = if is_pdf(l.meta.mime.as_str()) {
            let html = match PdfView::open(bytes.clone(), url.as_ref(), self.viewport.width) {
                Ok(v) => {
                    let html = v.html();
                    l.pdf = Some(v);
                    html
                }
                Err(e) => pdfview::error_html(e),
            };
            resincore_html::parse_str(&html, &ParseOptions::default()).document
        } else {
            parse_document(&bytes, &l.meta, url.as_ref())
        };
        if media::is_image_document(l.meta.mime.as_str()) {
            l.image = Some(bytes);
        }
        let recorder = Recorder::default();
        sheets::collect(&doc, &recorder);
        l.doc = Some(doc);
        let hrefs = recorder.0.into_inner();
        let nav = l.nav;
        let mut wanted = Vec::new();
        for href in hrefs {
            let target = url.as_ref().and_then(|u| u.join(&href).ok()).filter(|u| {
                matches!(u.scheme(), "http" | "https" | "file") && u.as_str().len() <= 8192
            });
            l.sheets.push(Sheet {
                href,
                text: None,
                done: target.is_none(),
            });
            if let Some(t) = target {
                wanted.push((l.sheets.len() - 1, t));
            }
        }
        for (index, target) in wanted {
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
        self.commit_if_ready(out);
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
            .is_some_and(|l| l.doc.is_some() && l.sheets.iter().all(|s| s.done));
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
        self.requests
            .retain(|_, p| matches!(p, Pending::Sheet { .. }));
        let title = document_title(&doc);
        let opts = LoadOptions {
            loader: &Loaded(&l.sheets),
            base_url: Some(l.meta.url.as_str()),
            ..LoadOptions::default()
        };
        let mut page = Page::from_document_with(doc, self.viewport, &opts);
        page.set_lifecycle(self.lifecycle);
        // `RESINCORE_REDUCED_MOTION=1`: match `prefers-reduced-motion: reduce` (reading the
        // OS setting is follow-up work; css-animations design §7).
        if std::env::var_os("RESINCORE_REDUCED_MOTION").is_some_and(|v| v == "1") {
            page.set_reduced_motion(true);
        }
        page.set_animations_enabled(true);
        // Relative `<img src>` resolves against the document's final URL.
        page.set_image_base_url(l.meta.url.as_str());
        if let Some(bytes) = l.image.take() {
            page.provide_image(l.meta.url.as_str(), &bytes);
        }
        if let Some(v) = &l.pdf {
            v.attach(&mut page);
        }
        self.pdf = l.pdf.take();
        self.pdf_more = self.pdf.is_some();
        self.page = Some(page);
        self.url = Url::parse(l.meta.url.as_str()).ok();
        self.invalidate();
        self.stats.commits += 1;
        out.push(FromRenderer::DidCommitNavigation {
            nav: l.nav,
            url: l.meta.url,
            title: BoundedString::truncated(&title),
        });
        if let Some(p) = self.page.as_mut() {
            let outputs = p.pending_resources();
            self.outputs(outputs, out);
        }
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
        }
    }

    fn input(&mut self, event: &InputEvent, out: &mut Vec<FromRenderer>) {
        if self.pdf.is_some() && self.pdf_zoom(event) {
            return;
        }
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

    /// Ctrl + `=` / `+` / `-` / `0` and Ctrl + wheel on a PDF view; `true` if the event was
    /// a zoom gesture.
    fn pdf_zoom(&mut self, event: &InputEvent) -> bool {
        use resincore_ipc::types::Modifiers;
        let dir = match event {
            InputEvent::KeyDown {
                key: Key::Character(c),
                mods,
                ..
            } if mods.has(Modifiers::CTRL) || mods.has(Modifiers::META) => match c.as_str() {
                "=" | "+" => 1,
                "-" | "_" => -1,
                "0" => 0,
                _ => return false,
            },
            InputEvent::Wheel { delta_y, mods, .. } if mods.has(Modifiers::CTRL) => {
                if *delta_y == 0 {
                    return true;
                }
                -delta_y.signum()
            }
            _ => return false,
        };
        let Some(v) = self.pdf.as_mut() else {
            return false;
        };
        if v.step_zoom(dir) {
            self.rebuild_pdf_page();
        }
        true
    }

    /// Lays the PDF view out again at its new zoom, keeping the relative scroll position.
    fn rebuild_pdf_page(&mut self) {
        let Some(v) = self.pdf.as_ref() else {
            return;
        };
        let ratio = self.page.as_ref().map_or(0.0, |p| {
            f64::from(p.root_scroll()) / f64::from(p.content_height().max(1))
        });
        let doc = resincore_html::parse_str(&v.html(), &ParseOptions::default()).document;
        let base = self.url.as_ref().map(|u| u.as_str().to_owned());
        let opts = LoadOptions {
            base_url: base.as_deref(),
            ..LoadOptions::default()
        };
        let mut page = Page::from_document_with(doc, self.viewport, &opts);
        page.set_lifecycle(self.lifecycle);
        v.attach(&mut page);
        // Scans the document; local page images request nothing.
        let _ = page.pending_resources();
        let y = (ratio * f64::from(page.content_height())).round() as i32;
        self.page = Some(page);
        self.scroll_to(y);
        self.pdf_more = true;
        self.invalidate();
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
        if self.lifecycle == Lifecycle::Active
            && let (Some(v), Some(p)) = (self.pdf.as_mut(), self.page.as_mut())
        {
            let (changed, more) = v.update(p, p.root_scroll(), self.viewport.height);
            self.pdf_more = more;
            if changed {
                self.invalidate();
            }
        }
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
                    page.paint(y, PxRect::new(0, 0, s.width, TILE_SIDE), s);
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
        PageOutput::Redraw(_) | PageOutput::FormStateChanged | PageOutput::ScrollTo(_) => {
            return None;
        }
    })
}

/// Whether a document of type `mime` opens in the PDF viewer.
pub fn is_pdf(mime: &str) -> bool {
    mime == "application/pdf"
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

    /// Tile regions `0..n` and one-shot byte regions from `1000`.
    #[derive(Default)]
    struct Mem {
        tiles: RefCell<BTreeMap<u32, Vec<u32>>>,
        blobs: RefCell<BTreeMap<u32, Vec<u8>>>,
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

    /// A PDF with `pages` pages of 240 × 120 pt, each with a black square at its corner.
    fn pdf_file(pages: usize) -> Vec<u8> {
        let content = b"0 g 0 0 60 60 re f";
        let mut objs: Vec<Vec<u8>> = vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            format!(
                "<< /Type /Pages /Count {pages} /MediaBox [0 0 240 120] /Kids [{}] >>",
                (0..pages)
                    .map(|i| format!("{} 0 R", 4 + i))
                    .collect::<Vec<_>>()
                    .join(" ")
            )
            .into_bytes(),
        ];
        let mut c = format!(
            "<< /Length {} >>
stream
",
            content.len()
        )
        .into_bytes();
        c.extend_from_slice(content);
        c.extend_from_slice(
            b"
endstream",
        );
        objs.push(c);
        for _ in 0..pages {
            objs.push(b"<< /Type /Page /Parent 2 0 R /Contents 3 0 R >>".to_vec());
        }
        let mut out = b"%PDF-1.4
"
        .to_vec();
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out.extend(
                format!(
                    "{} 0 obj
",
                    i + 1
                )
                .into_bytes(),
            );
            out.extend_from_slice(o);
            out.extend_from_slice(
                b"
endobj
",
            );
        }
        let xref = out.len();
        out.extend(
            format!(
                "xref
0 {}
0000000000 65535 f 
",
                objs.len() + 1
            )
            .into_bytes(),
        );
        for o in offs {
            out.extend(
                format!(
                    "{o:010} 00000 n 
"
                )
                .into_bytes(),
            );
        }
        out.extend(
            format!(
                "trailer
<< /Size {} /Root 1 0 R >>
startxref
{xref}
%%EOF
",
                objs.len() + 1
            )
            .into_bytes(),
        );
        out
    }

    fn open_pdf(host: &mut RendererHost, mem: &Mem, bytes: &[u8]) -> Vec<FromRenderer> {
        let mut m = meta("https://a.test/docs/report.pdf");
        m.mime = BoundedString::truncated("application/pdf");
        host.handle(
            ToRenderer::Navigate {
                nav: NavId(3),
                meta: m,
                body: BodyId(4),
            },
            mem,
        );
        host.handle(chunk(4, bytes), mem);
        host.handle(ToRenderer::BodyEnd { body: BodyId(4) }, mem)
    }

    #[test]
    fn a_pdf_opens_as_pages_rendered_near_the_viewport() {
        let mem = Mem::default();
        let mut host = RendererHost::new(BuildId::default());
        start(&mut host, &mem, 16);
        let out = open_pdf(&mut host, &mem, &pdf_file(6));
        assert!(
            !out.iter()
                .any(|m| matches!(m, FromRenderer::RequestResource { .. })),
            "{out:?}"
        );
        let Some(FromRenderer::DidCommitNavigation { title, .. }) = out.first() else {
            panic!("{out:?}");
        };
        assert_eq!(title.as_str(), "report.pdf");
        // Fit width in a 300 px viewport: pages 276 × 138 px, 12 px apart.
        let page = host.page().expect("page");
        assert_eq!(page.content_height(), 12 + 6 * (138 + 12));
        // Two pages per frame; more wanted, so frames keep coming.
        assert_eq!(page.images().decoded_bytes(), 2 * 276 * 138 * 4);
        assert!(out.contains(&FromRenderer::Animating(true)), "{out:?}");
        let out = host.handle(ToRenderer::BeginFrame { time_ms: 16 }, &mem);
        // Pages 1–3 are within a screen of the viewport (0..400 px); 4–6 are not.
        let page = host.page().expect("page");
        assert_eq!(page.images().decoded_bytes(), 3 * 276 * 138 * 4);
        assert!(out.contains(&FromRenderer::Animating(false)), "{out:?}");
        let items = page.image_items(0, 0);
        assert_eq!(items.len(), 3, "{items:?}");
        let resincore_paint::Item::Image { dest, .. } = &items[0] else {
            panic!("{items:?}");
        };
        let px = resincore_layout::PX;
        assert_eq!((dest.x / px, dest.y / px), (12, 12), "{dest:?}");
        assert_eq!((dest.width / px, dest.height / px), (276, 138));
        // Scrolling to the end renders the last pages and drops the first.
        host.handle(ToRenderer::ScrollTo(IpcPoint { x: 0, y: 700 * 64 }), &mem);
        host.handle(ToRenderer::BeginFrame { time_ms: 32 }, &mem);
        let page = host.page().expect("page");
        assert!(page.local_image_ready("resincore-pdf-page:6"));
        assert!(!page.local_image_ready("resincore-pdf-page:1"));
    }

    #[test]
    fn ctrl_plus_zooms_a_pdf_and_bad_pdfs_show_a_notice() {
        let mem = Mem::default();
        let mut host = RendererHost::new(BuildId::default());
        start(&mut host, &mem, 16);
        open_pdf(&mut host, &mem, &pdf_file(2));
        let before = host.page().expect("page").content_height();
        let key = |c: &str| {
            ToRenderer::Input(InputEvent::KeyDown {
                key: Key::Character(BoundedString::truncated(c)),
                repeat: false,
                mods: resincore_ipc::types::Modifiers(resincore_ipc::types::Modifiers::CTRL),
            })
        };
        host.handle(key("="), &mem);
        let zoomed = host.page().expect("page").content_height();
        assert!(zoomed > before, "{before} {zoomed}");
        host.handle(key("0"), &mem);
        // 100 %: 240 pt = 320 px wide, 160 px tall.
        assert_eq!(
            host.page().expect("page").content_height(),
            12 + 2 * (160 + 12)
        );
        // A body that is not a PDF commits a notice instead.
        let out = open_pdf(&mut host, &mem, b"not a pdf at all");
        assert!(
            matches!(out.first(), Some(FromRenderer::DidCommitNavigation { .. })),
            "{out:?}"
        );
        assert_eq!(host.page().expect("page").images().decoded_bytes(), 0);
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
}
