//! [`Browser`]: tabs, navigation, input routing, the browser side of the renderer and
//! network contracts, and compositing (design §5).

use std::collections::BTreeMap;

use patina_gfx::Canvas;
use patina_ipc::codec::{BoundedString, BoundedVec};
use patina_ipc::net::{Credentials, Destination, FromNet, NetError, NetMethod, ToNet};
use patina_ipc::renderer::{
    Bytes, FromRenderer, MAX_TILES, ResourceError, ResponseMeta, TileUpdate, ToRenderer,
};
use patina_ipc::types::{
    BodyId, BuildId, CursorKind, Disposition, EditCommand, InputEvent, IpcPoint, IpcRect, Key,
    Lifecycle, Modifiers, MouseButton, NamedKey, NavId, NavMethod, RendererId, ReqId, ResourceKind,
    ShmId, TileId,
};
use patina_render::PxRect;
use patina_render::host::TILE_SIDE;
use patina_url::Url;

use crate::address::{AddressBar, EditKey, Typed, classify};
use crate::chrome::{self, BrowserPage, CHROME_H, ChromeView, Fonts, Hit, Layout, TabView};
use crate::event::{
    Command, DamageRect, ImeEvent, Monotonic, ShellEffect, ShellEvent, Size, TabId, UiInput,
};
use crate::history::SessionHistory;
use crate::memory::{SharedMemory, TilePools};

mod sandbox;

/// Most tabs open at once.
pub const MAX_TABS: usize = 500;
/// Most subresource requests one renderer may have outstanding (design §4.1 quota).
pub const MAX_RESOURCES_PER_RENDERER: usize = 256;
/// Largest subresource body delivered to a renderer.
pub const MAX_RESOURCE_BYTES: usize = 16 << 20;
/// Largest window side.
pub const MAX_WINDOW_SIDE: u32 = patina_gfx::MAX_CANVAS_SIDE;
/// Most unanswered copy requests counted per renderer.
const MAX_COPIES_PENDING: u32 = 64;
/// Most abandoned navigations remembered per renderer.
const MAX_STALE_NAVS: usize = 16;
/// Product name in the window title.
pub const PRODUCT: &str = "ResinCore Browser";

/// The user profile. Phase 3 wave A keeps nothing on disk; `patina-store` (history,
/// bookmarks, session journal) attaches here after WP-ST merges.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Profile {
    /// Profile name (for the window title of non-default profiles later).
    pub name: String,
}

impl Profile {
    /// A profile that keeps nothing.
    pub fn ephemeral() -> Profile {
        Profile {
            name: "ephemeral".into(),
        }
    }
}

/// What the browser needs from its surroundings at start (design §5). Clipboard, spawning
/// and the network are effects and events, not calls, so the core never blocks on them.
pub trait Environment {
    /// Build id renderers must answer `Hello` with (design §12.2).
    fn build_id(&self) -> BuildId;
    /// The clock at start.
    fn now(&self) -> Monotonic;
}

/// A deterministic environment for tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FakeEnvironment {
    /// Build id.
    pub build: BuildId,
    /// Clock at start.
    pub now: Monotonic,
}

impl Environment for FakeEnvironment {
    fn build_id(&self) -> BuildId {
        self.build
    }
    fn now(&self) -> Monotonic {
        self.now
    }
}

/// What a tab's content area shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TabContent {
    /// The new-tab page.
    NewTab,
    /// `about:blank`.
    Blank,
    /// The renderer's page (its tiles).
    Page,
    /// A navigation failed.
    Error {
        /// Address.
        url: String,
        /// Reason in words.
        reason: String,
    },
    /// The renderer died or was stopped.
    Crashed,
}

/// How a navigation moves the session history when it commits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NavKind {
    New,
    History(usize),
    Reload,
}

#[derive(Clone, Debug)]
struct PendingNav {
    url: String,
    kind: NavKind,
    net_req: ReqId,
    /// Set once `Navigate` went to the renderer.
    nav: Option<NavId>,
    renderer_body: Option<BodyId>,
}

#[derive(Debug)]
struct Tab {
    id: TabId,
    pinned: bool,
    renderer: Option<RendererId>,
    history: SessionHistory,
    content: TabContent,
    url: String,
    title: String,
    loading: Option<PendingNav>,
    /// Tiles the browser holds, by document position (px).
    tiles: BTreeMap<(i32, i32), TileId>,
    /// Root scroll offset of the page (px), from the last frame.
    scroll: (i32, i32),
    /// Content size (px), from the last frame.
    content_size: (u32, u32),
    form_state: Vec<u8>,
    find: (u32, u32),
}

impl Tab {
    fn new(id: TabId) -> Tab {
        Tab {
            id,
            pinned: false,
            renderer: None,
            history: SessionHistory::default(),
            content: TabContent::NewTab,
            url: String::new(),
            title: String::new(),
            loading: None,
            tiles: BTreeMap::new(),
            scroll: (0, 0),
            content_size: (0, 0),
            form_state: Vec::new(),
            find: (0, 0),
        }
    }

    fn display_title(&self) -> String {
        if !self.title.is_empty() {
            return self.title.clone();
        }
        if let Some(p) = &self.loading {
            return p.url.clone();
        }
        match &self.content {
            TabContent::NewTab => "New tab".into(),
            _ if self.url.is_empty() => "Untitled".into(),
            _ => self.url.clone(),
        }
    }
}

/// A snapshot of one tab, for tests and the window adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabInfo {
    /// Id.
    pub id: TabId,
    /// Committed URL ("" for the new-tab page).
    pub url: String,
    /// Title as shown in the strip.
    pub title: String,
    /// Pinned.
    pub pinned: bool,
    /// A navigation is in progress.
    pub loading: bool,
    /// What the content area shows.
    pub content: TabContent,
    /// Back is possible.
    pub can_back: bool,
    /// Forward is possible.
    pub can_forward: bool,
    /// The tab's renderer, if it has one.
    pub renderer: Option<RendererId>,
    /// Root scroll offset of the page (px).
    pub scroll: (i32, i32),
}

/// The browser side of one renderer channel.
#[derive(Debug)]
struct Channel {
    tab: TabId,
    memory: SharedMemory,
    granted: BTreeMap<TileId, ShmId>,
    ready: bool,
    next_nav: u32,
    next_body: u32,
    outstanding: usize,
    /// Navigations given up on whose late commit is ignored.
    stale_navs: Vec<NavId>,
    /// URL of the document the renderer shows or loads (the last `Navigate`): the base for
    /// checking what it asks for.
    doc_url: String,
    /// Site the renderer is locked to (design §13.2; see `renderer_site`).
    site: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NetPurpose {
    Document { tab: TabId },
    Resource { renderer: RendererId, req: ReqId },
}

#[derive(Debug)]
struct NetRequest {
    purpose: NetPurpose,
    body: Option<BodyId>,
    meta: Option<ResponseMeta>,
    bytes: Vec<u8>,
    too_large: bool,
}

/// Which field has the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    /// The address bar.
    Address,
    /// The page.
    Content,
}

/// The headless browser core: takes [`ShellEvent`]s, returns [`ShellEffect`]s, and draws the
/// window with [`Browser::composite`].
pub struct Browser {
    build: BuildId,
    profile: Profile,
    size: Size,
    tabs: Vec<Tab>,
    active: usize,
    next_tab: u32,
    next_renderer: u32,
    next_net_req: u32,
    channels: BTreeMap<RendererId, Channel>,
    net: BTreeMap<ReqId, NetRequest>,
    bodies: BTreeMap<BodyId, ReqId>,
    address: AddressBar,
    prompt: Option<String>,
    focus: Focus,
    now: Monotonic,
    last_anim: u64,
    drag: Option<TabId>,
    capture: bool,
    pointer_in_content: bool,
    /// `Copy`/`Cut` sent to a renderer and not yet answered with `SelectionText`.
    copies_pending: BTreeMap<RendererId, u32>,
    paste_target: Option<Focus>,
    bad_messages: Vec<(RendererId, &'static str)>,
    fonts: Fonts,
    out: Vec<ShellEffect>,
    /// Renderer processes and their tile sections, when renderers run in processes.
    pools: Option<TilePools>,
}

impl std::fmt::Debug for Browser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Browser")
            .field("size", &self.size)
            .field("tabs", &self.tabs.len())
            .field("active", &self.active)
            .finish()
    }
}

fn origin_of(url: &str) -> BoundedString<512> {
    match Url::parse(url) {
        Ok(u) => BoundedString::truncated(&u.origin().to_string()),
        Err(_) => BoundedString::default(),
    }
}

/// The site a renderer showing `url` is locked to (design §13.2): `scheme://registrable
/// domain` (`patina_url::site`), or `scheme:` for URLs without one (all `file:` pages are one
/// site).
fn renderer_site(url: &str) -> String {
    match Url::parse(url) {
        Ok(u) => match patina_url::site(&u) {
            Some(s) => s.to_string(),
            None => format!("{}:", u.scheme()),
        },
        Err(_) => String::from("invalid:"),
    }
}

fn intersect(a: PxRect, b: PxRect) -> PxRect {
    let x0 = i64::from(a.x).max(i64::from(b.x));
    let y0 = i64::from(a.y).max(i64::from(b.y));
    let x1 = (i64::from(a.x) + i64::from(a.width)).min(i64::from(b.x) + i64::from(b.width));
    let y1 = (i64::from(a.y) + i64::from(a.height)).min(i64::from(b.y) + i64::from(b.height));
    if x1 <= x0 || y1 <= y0 {
        return PxRect::default();
    }
    PxRect::new(x0 as i32, y0 as i32, (x1 - x0) as u32, (y1 - y0) as u32)
}

fn is_empty(r: PxRect) -> bool {
    r.width == 0 || r.height == 0
}

/// `round(x / 255)` for `x` in `0..=255 * 255`.
fn div255(x: u32) -> u32 {
    let t = x + 128;
    (t + (t >> 8)) >> 8
}

/// Source-over of premultiplied `src` onto `dst` (`0xAARRGGBB`).
fn over(dst: u32, src: u32) -> u32 {
    let sa = src >> 24;
    if sa == 255 {
        return src;
    }
    if src == 0 {
        return dst;
    }
    let inv = 255 - sa;
    let ch = |shift: u32| -> u32 {
        let s = (src >> shift) & 0xFF;
        let d = (dst >> shift) & 0xFF;
        (s + div255(d * inv)).min(255) << shift
    };
    ch(24) | ch(16) | ch(8) | ch(0)
}

fn net_reason(e: NetError) -> &'static str {
    match e {
        NetError::Dns => "The server's name could not be found.",
        NetError::Connect => "The server could not be reached.",
        NetError::Tls => "A secure connection could not be made.",
        NetError::Certificate => "The server's certificate is not valid.",
        NetError::Timeout => "The server took too long to answer.",
        NetError::TooLarge => "The response was too large.",
        NetError::Blocked => "The request was blocked.",
        NetError::Protocol => "The server sent a response that could not be read.",
        NetError::Cancelled => "The request was cancelled.",
    }
}

fn content_type(headers: &[(BoundedString<256>, BoundedString<8192>)]) -> (String, Option<String>) {
    let value = headers
        .iter()
        .find(|(k, _)| k.as_str().eq_ignore_ascii_case("content-type"))
        .map(|(_, v)| v.as_str());
    match value.and_then(patina_net::mime::parse_content_type) {
        Some(ct) => (ct.essence, ct.charset),
        None => (String::new(), None),
    }
}

impl Browser {
    /// A browser with one new tab, for a 1280 × 800 window.
    pub fn new(profile: Profile, env: &dyn Environment) -> Browser {
        let mut b = Browser {
            build: env.build_id(),
            profile,
            size: Size::new(1280, 800),
            tabs: Vec::new(),
            active: 0,
            next_tab: 1,
            next_renderer: 1,
            next_net_req: 1,
            channels: BTreeMap::new(),
            net: BTreeMap::new(),
            bodies: BTreeMap::new(),
            address: AddressBar::default(),
            prompt: None,
            focus: Focus::Address,
            now: env.now(),
            last_anim: 0,
            drag: None,
            capture: false,
            pointer_in_content: false,
            copies_pending: BTreeMap::new(),
            paste_target: None,
            bad_messages: Vec::new(),
            fonts: Fonts::new(),
            out: Vec::new(),
            pools: None,
        };
        b.open_tab(None, true);
        b.out.clear();
        b
    }

    /// Handle one event; returns what the outside world must do, in order.
    pub fn handle(&mut self, ev: ShellEvent) -> Vec<ShellEffect> {
        match ev {
            ShellEvent::Resize(s) => self.resize(s),
            ShellEvent::Input(i) => self.input(i),
            ShellEvent::Ime(i) => self.ime(i),
            ShellEvent::Tick(t) => self.tick(t),
            ShellEvent::Renderer(id, m) => self.renderer_message(id, m),
            ShellEvent::Net(m) => self.net_message(m),
            ShellEvent::Command(c) => self.command(c),
            ShellEvent::RendererGone(id) => self.renderer_gone(id),
            ShellEvent::NetRestarted => self.net_restarted(),
        }
        std::mem::take(&mut self.out)
    }

    // ---- Accessors -------------------------------------------------------------------

    /// The profile.
    pub fn profile(&self) -> &Profile {
        &self.profile
    }

    /// Window size.
    pub fn size(&self) -> Size {
        self.size
    }

    /// The page area of the window.
    pub fn content_rect(&self) -> PxRect {
        PxRect::new(
            0,
            CHROME_H as i32,
            self.size.width,
            self.size.height.saturating_sub(CHROME_H),
        )
    }

    /// Every tab in strip order.
    pub fn tabs(&self) -> Vec<TabInfo> {
        self.tabs
            .iter()
            .map(|t| TabInfo {
                id: t.id,
                url: t.url.clone(),
                title: t.display_title(),
                pinned: t.pinned,
                loading: t.loading.is_some(),
                content: t.content.clone(),
                can_back: t.history.can_back(),
                can_forward: t.history.can_forward(),
                renderer: t.renderer,
                scroll: t.scroll,
            })
            .collect()
    }

    /// The active tab.
    pub fn active_tab(&self) -> Option<TabId> {
        self.tabs.get(self.active).map(|t| t.id)
    }

    /// Session history of a tab.
    pub fn history(&self, tab: TabId) -> Option<&SessionHistory> {
        self.tabs.iter().find(|t| t.id == tab).map(|t| &t.history)
    }

    /// The address field.
    pub fn address(&self) -> &AddressBar {
        &self.address
    }

    /// The open-as-https question, as the URL it would open.
    pub fn prompt(&self) -> Option<&str> {
        self.prompt.as_deref()
    }

    /// Which field has the keyboard.
    pub fn focus(&self) -> Focus {
        self.focus
    }

    /// Shared memory of a renderer channel (the "handles" a new renderer receives).
    pub fn renderer_memory(&self, renderer: RendererId) -> Option<SharedMemory> {
        self.channels.get(&renderer).map(|c| c.memory.clone())
    }

    /// Renderers stopped for bad messages, with the reason.
    pub fn bad_messages(&self) -> &[(RendererId, &'static str)] {
        &self.bad_messages
    }

    /// Form state the renderer last reported for a tab (for the session journal).
    pub fn form_state(&self, tab: TabId) -> Option<&[u8]> {
        self.tabs
            .iter()
            .find(|t| t.id == tab)
            .map(|t| t.form_state.as_slice())
    }

    /// Find result the renderer last reported for a tab: `(matches, current)`.
    pub fn find_result(&self, tab: TabId) -> Option<(u32, u32)> {
        self.tabs.iter().find(|t| t.id == tab).map(|t| t.find)
    }

    /// Requests in flight on the network interface.
    pub fn net_requests_in_flight(&self) -> usize {
        self.net.len()
    }

    // ---- Effects helpers -------------------------------------------------------------

    fn full(&self) -> DamageRect {
        PxRect::new(0, 0, self.size.width, self.size.height)
    }

    fn redraw_all(&mut self) {
        let r = self.full();
        self.out.push(ShellEffect::Redraw(r));
    }

    fn redraw_chrome(&mut self) {
        let mut r = PxRect::new(0, 0, self.size.width, CHROME_H);
        if self.prompt.is_some() {
            // The question box hangs below the toolbar.
            let pinned: Vec<bool> = self.tabs.iter().map(|t| t.pinned).collect();
            let (b, _, _) = Layout::new(self.size.width, &pinned).prompt();
            r.height = r.height.max((b.y + b.height as i32).max(0) as u32);
        }
        self.out.push(ShellEffect::Redraw(r));
    }

    fn send_renderer(&mut self, id: RendererId, msg: ToRenderer) {
        self.out.push(ShellEffect::ToRenderer(id, msg));
    }

    fn set_title(&mut self) {
        let title = match self.tabs.get(self.active) {
            Some(t) => format!("{} - {PRODUCT}", t.display_title()),
            None => PRODUCT.to_owned(),
        };
        self.out.push(ShellEffect::SetTitle(title));
    }

    fn tab_index(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    fn viewport(&self) -> (u32, u32) {
        (
            self.size.width.max(1),
            self.size.height.saturating_sub(CHROME_H).max(1),
        )
    }

    fn active_page_renderer(&self) -> Option<RendererId> {
        let t = self.tabs.get(self.active)?;
        (t.content == TabContent::Page)
            .then_some(t.renderer)
            .flatten()
    }

    // ---- Renderers -------------------------------------------------------------------

    /// Run renderers in processes (design §13): channels are grouped into one process per
    /// site by `pools`, and their tiles live in that process's shared section. Without this
    /// call (the harness, `--single-process`) tiles stay in process memory.
    pub fn use_process_tiles(&mut self, pools: TilePools) {
        self.pools = Some(pools);
    }

    /// Tiles a renderer needs to cover the window: the visible columns and rows of
    /// [`TILE_SIDE`] tiles, one more of each for a scroll offset between tiles (design §4.4).
    fn window_tiles(&self) -> usize {
        let (w, h) = self.viewport();
        let cols = w.div_ceil(TILE_SIDE) as usize + 1;
        let rows = h.div_ceil(TILE_SIDE) as usize + 1;
        cols.saturating_mul(rows).min(MAX_TILES)
    }

    /// Grant renderer `id` tiles up to what the window needs; tiles already granted stay.
    fn grant_for_window(&mut self, id: RendererId) {
        let want = self.window_tiles();
        let Some(c) = self.channels.get_mut(&id) else {
            return;
        };
        let mut grant = BoundedVec::default();
        while c.granted.len() < want {
            let Some(shm) = c.memory.alloc_tile() else {
                break;
            };
            let tile = TileId(shm.0);
            if grant.push((tile, shm)).is_err() {
                break;
            }
            c.granted.insert(tile, shm);
        }
        if !grant.as_slice().is_empty() {
            self.send_renderer(id, ToRenderer::GrantTiles(grant));
        }
    }

    fn spawn(&mut self, ti: usize, site: &str) -> Option<RendererId> {
        let tab = self.tabs.get(ti)?;
        let tab_id = tab.id;
        let id = RendererId(self.next_renderer);
        self.next_renderer = self.next_renderer.wrapping_add(1).max(1);
        let memory = match &self.pools {
            None => SharedMemory::new(),
            Some(p) => p.attach(id, site).ok()?,
        };
        self.channels.insert(
            id,
            Channel {
                tab: tab_id,
                memory,
                granted: BTreeMap::new(),
                ready: false,
                next_nav: 1,
                next_body: 1,
                outstanding: 0,
                stale_navs: Vec::new(),
                doc_url: String::new(),
                site: site.to_owned(),
            },
        );
        let (w, h) = self.viewport();
        let lifecycle = if ti == self.active {
            Lifecycle::Active
        } else {
            Lifecycle::Background
        };
        self.out.push(ShellEffect::SpawnRenderer {
            renderer: id,
            site: Some(site.to_owned()),
            build: self.build,
        });
        self.send_renderer(
            id,
            ToRenderer::Hello {
                build: self.build,
                renderer: id,
                site: Some(BoundedString::truncated(site)),
            },
        );
        self.grant_for_window(id);
        self.send_renderer(
            id,
            ToRenderer::Resize {
                width: w,
                height: h,
                scale_64: 64,
            },
        );
        self.send_renderer(id, ToRenderer::SetLifecycle(lifecycle));
        if let Some(t) = self.tabs.get_mut(ti) {
            t.renderer = Some(id);
            t.tiles.clear();
        }
        Some(id)
    }

    /// Stop a renderer: `Shutdown`, close its channel, cancel its requests.
    fn close_renderer(&mut self, id: RendererId) {
        if self.channels.remove(&id).is_none() {
            return;
        }
        if let Some(p) = &self.pools {
            p.detach(id);
        }
        self.send_renderer(id, ToRenderer::Shutdown);
        self.out.push(ShellEffect::CloseRenderer(id));
        let gone: Vec<ReqId> = self
            .net
            .iter()
            .filter(|(_, r)| matches!(r.purpose, NetPurpose::Resource { renderer, .. } if renderer == id))
            .map(|(k, _)| *k)
            .collect();
        for req in gone {
            self.drop_net_request(req, true);
        }
        self.copies_pending.remove(&id);
        for t in &mut self.tabs {
            if t.renderer == Some(id) {
                t.renderer = None;
                t.tiles.clear();
            }
        }
    }

    /// A renderer's process went away (design §13.1): show the crash page in its tab.
    fn renderer_gone(&mut self, id: RendererId) {
        let Some(tab) = self.channels.get(&id).map(|c| c.tab) else {
            return;
        };
        self.close_renderer(id);
        if let Some(ti) = self.tab_index(tab) {
            self.cancel_loading(ti, false);
            if let Some(t) = self.tabs.get_mut(ti) {
                t.content = TabContent::Crashed;
            }
            if ti == self.active {
                self.redraw_all();
            }
        }
    }

    /// The network service was restarted (design §13.1): every request in flight fails with
    /// an error the user can retry.
    fn net_restarted(&mut self) {
        let reqs: Vec<ReqId> = self.net.keys().copied().collect();
        for req in reqs {
            self.net_message(FromNet::Failed {
                req,
                error: NetError::Connect,
            });
        }
    }

    /// A renderer broke the contract: stop it and show the crash page in its tab.
    fn bad_message(&mut self, id: RendererId, why: &'static str) {
        if self.bad_messages.len() < 64 {
            self.bad_messages.push((id, why));
        }
        let tab = self.channels.get(&id).map(|c| c.tab);
        self.close_renderer(id);
        if let Some(ti) = tab.and_then(|t| self.tab_index(t)) {
            self.cancel_loading(ti, false);
            if let Some(t) = self.tabs.get_mut(ti) {
                t.content = TabContent::Crashed;
            }
            if ti == self.active {
                self.redraw_all();
            }
        }
    }

    fn drop_net_request(&mut self, req: ReqId, cancel: bool) {
        if let Some(r) = self.net.remove(&req) {
            if let Some(b) = r.body {
                self.bodies.remove(&b);
            }
            if let NetPurpose::Resource { renderer, .. } = r.purpose {
                if let Some(c) = self.channels.get_mut(&renderer) {
                    c.outstanding = c.outstanding.saturating_sub(1);
                }
            }
            if cancel {
                self.out.push(ShellEffect::ToNet(ToNet::Cancel(req)));
            }
        }
    }

    fn renderer_message(&mut self, id: RendererId, msg: FromRenderer) {
        let Some(ch) = self.channels.get(&id) else {
            return;
        };
        let tab_id = ch.tab;
        let Some(ti) = self.tab_index(tab_id) else {
            return;
        };
        if !ch.ready && !matches!(msg, FromRenderer::Ready { .. }) {
            return self.bad_message(id, "message before Ready");
        }
        match msg {
            FromRenderer::Ready { build } => {
                if build != self.build {
                    return self.bad_message(id, "build id differs");
                }
                if let Some(c) = self.channels.get_mut(&id) {
                    c.ready = true;
                }
            }
            FromRenderer::DidCommitNavigation { nav, url, title } => {
                let expected = self.tabs[ti].loading.as_ref().and_then(|p| p.nav);
                if expected != Some(nav) {
                    if self
                        .channels
                        .get(&id)
                        .is_some_and(|c| c.stale_navs.contains(&nav))
                    {
                        // A navigation the tab gave up on committed before it heard.
                        return;
                    }
                    return self.bad_message(id, "commit of a navigation not sent");
                }
                let Ok(u) = Url::parse(url.as_str()) else {
                    return self.bad_message(id, "commit with an invalid URL");
                };
                self.commit(ti, u.as_str(), title.as_str(), TabContent::Page);
            }
            FromRenderer::TitleChanged(t) => {
                let tab = &mut self.tabs[ti];
                tab.title = t.into_string();
                let title = tab.title.clone();
                tab.history.replace_current(None, &title);
                if ti == self.active {
                    self.set_title();
                }
                self.redraw_chrome();
            }
            FromRenderer::Frame {
                tiles,
                damage,
                content,
                scroll,
            } => self.frame(id, ti, tiles.as_slice(), damage, content, scroll),
            FromRenderer::RequestNavigation {
                url,
                method,
                body,
                disposition,
                user_gesture: _,
            } => {
                let Some(target) = self.allowed_url(id, url.as_str(), true) else {
                    return;
                };
                let (method, body) = match method {
                    NavMethod::Get => (NetMethod::Get, None),
                    NavMethod::PostUrlEncoded => (NetMethod::Post, body.map(BoundedVec::into_vec)),
                };
                match disposition {
                    Disposition::CurrentTab => {
                        self.navigate(ti, target, NavKind::New, method, body);
                    }
                    Disposition::NewTab => {
                        if let Some(new) = self.open_tab(None, true) {
                            self.navigate(new, target, NavKind::New, method, body);
                        }
                    }
                    // Downloads arrive with WP-NE and the download bar (wave B).
                    Disposition::Download => {}
                }
            }
            FromRenderer::RequestResource { req, url, kind } => {
                self.request_resource(id, req, url.as_str(), kind)
            }
            FromRenderer::CursorChanged(c) => {
                if ti == self.active && self.pointer_in_content {
                    self.out.push(ShellEffect::SetCursor(c));
                }
            }
            FromRenderer::SelectionText(bytes) => {
                match self.copies_pending.get_mut(&id) {
                    Some(n) if *n > 1 => *n -= 1,
                    Some(_) => {
                        self.copies_pending.remove(&id);
                    }
                    None => return self.bad_message(id, "selection text not asked for"),
                }
                let data = match bytes {
                    Bytes::Inline(v) => Some(v.into_vec()),
                    Bytes::Shared { shm, len } => {
                        let len = len.min(patina_ipc::renderer::MAX_SELECTION as u32);
                        self.channels
                            .get(&id)
                            .and_then(|c| c.memory.take_blob(shm, len))
                    }
                };
                if let Some(d) = data {
                    let text = String::from_utf8_lossy(&d).into_owned();
                    if !text.is_empty() {
                        self.out.push(ShellEffect::ClipboardWrite(text));
                    }
                }
            }
            FromRenderer::FindResult { matches, current } => {
                self.tabs[ti].find = (matches, current.min(matches));
            }
            FromRenderer::ImeCaret(r) => {
                if ti == self.active && self.focus == Focus::Content {
                    let area = r.map(|r| {
                        PxRect::new(
                            r.x.div_euclid(64),
                            (r.y.div_euclid(64)).saturating_add(CHROME_H as i32),
                            (r.width.max(0) / 64) as u32,
                            (r.height.max(0) / 64) as u32,
                        )
                    });
                    self.out.push(ShellEffect::SetImeArea(area));
                }
            }
            FromRenderer::FormState(v) => self.tabs[ti].form_state = v.into_vec(),
        }
    }

    /// Check a URL renderer `id` asked for against the document it is showing or loading
    /// (the last `Navigate` sent on the channel): it parses and its scheme is one the browser
    /// loads for that document. `file:` only from `file:` documents; a `file:` subresource
    /// must also be inside the document's folder (phase-2 rule, design §4.3).
    fn allowed_url(&self, id: RendererId, url: &str, navigation: bool) -> Option<String> {
        let u = Url::parse(url).ok()?;
        let doc = self
            .channels
            .get(&id)
            .and_then(|c| Url::parse(&c.doc_url).ok());
        let ok = match u.scheme() {
            "http" | "https" => true,
            "file" => doc.as_ref().is_some_and(|d| {
                d.scheme() == "file"
                    && (navigation || {
                        let dir = d.path().rfind('/').map_or("/", |i| &d.path()[..=i]);
                        d.host_str() == u.host_str() && u.path().starts_with(dir)
                    })
            }),
            "about" => navigation && u.as_str() == "about:blank",
            _ => false,
        };
        ok.then(|| u.as_str().to_owned())
    }

    fn request_resource(&mut self, id: RendererId, req: ReqId, url: &str, kind: ResourceKind) {
        let busy = self
            .net
            .values()
            .any(|r| r.purpose == NetPurpose::Resource { renderer: id, req });
        if busy {
            return self.bad_message(id, "request id reused");
        }
        let over = self
            .channels
            .get(&id)
            .is_none_or(|c| c.outstanding >= MAX_RESOURCES_PER_RENDERER);
        let target = self.allowed_url(id, url, false);
        let Some(target) = target.filter(|_| !over) else {
            self.send_renderer(
                id,
                ToRenderer::ResourceFailed {
                    req,
                    error: ResourceError::Blocked,
                },
            );
            return;
        };
        if let Some(c) = self.channels.get_mut(&id) {
            c.outstanding += 1;
        }
        let net_req = self.new_net_request(NetPurpose::Resource { renderer: id, req });
        let site = origin_of(self.channels.get(&id).map_or("", |c| c.doc_url.as_str()));
        let destination = match kind {
            ResourceKind::Stylesheet => Destination::Stylesheet,
            ResourceKind::Image => Destination::Image,
            ResourceKind::Font => Destination::Font,
        };
        self.out.push(ShellEffect::ToNet(ToNet::Fetch {
            req: net_req,
            url: BoundedString::truncated(&target),
            method: NetMethod::Get,
            headers: BoundedVec::default(),
            body: None,
            destination,
            top_level_site: site.clone(),
            initiator_site: Some(site),
            credentials: Credentials::Include,
        }));
    }

    fn new_net_request(&mut self, purpose: NetPurpose) -> ReqId {
        let mut req = ReqId(self.next_net_req);
        while self.net.contains_key(&req) {
            req = ReqId(req.0.wrapping_add(1).max(1));
        }
        self.next_net_req = req.0.wrapping_add(1).max(1);
        self.net.insert(
            req,
            NetRequest {
                purpose,
                body: None,
                meta: None,
                bytes: Vec::new(),
                too_large: false,
            },
        );
        req
    }

    fn frame(
        &mut self,
        id: RendererId,
        ti: usize,
        updates: &[TileUpdate],
        damage: IpcRect,
        content: (u32, u32),
        scroll: IpcPoint,
    ) {
        let Some(ch) = self.channels.get(&id) else {
            return;
        };
        let limit = 1 << 24;
        let side = TILE_SIDE as i32;
        for (i, u) in updates.iter().enumerate() {
            let pos_ok = u.x >= 0
                && u.y >= 0
                && u.x < limit
                && u.y < limit
                && u.x % side == 0
                && u.y % side == 0;
            if !pos_ok {
                return self.bad_message(id, "tile position");
            }
            if !ch.granted.contains_key(&u.tile) {
                return self.bad_message(id, "tile not granted");
            }
            if updates[..i].iter().any(|v| v.tile == u.tile) {
                return self.bad_message(id, "tile twice in one frame");
            }
            if self.tabs[ti].tiles.values().any(|t| *t == u.tile) {
                return self.bad_message(id, "tile written before release");
            }
        }
        let mut release = BoundedVec::<TileId, MAX_TILES>::default();
        let (vw, vh) = self.viewport();
        let tab = &mut self.tabs[ti];
        for u in updates {
            if let Some(old) = tab.tiles.insert((u.x, u.y), u.tile) {
                let _ = release.push(old);
            }
        }
        let old_scroll = tab.scroll;
        tab.scroll = (scroll.x.max(0) / 64, scroll.y.max(0) / 64);
        let scrolled = tab.scroll != old_scroll;
        tab.content_size = content;
        let (sx, sy) = (i64::from(tab.scroll.0), i64::from(tab.scroll.1));
        let s = i64::from(TILE_SIDE);
        let out_of_view: Vec<(i32, i32)> = tab
            .tiles
            .keys()
            .filter(|(x, y)| {
                let (x, y) = (i64::from(*x), i64::from(*y));
                x >= sx + i64::from(vw) || x + s <= sx || y >= sy + i64::from(vh) || y + s <= sy
            })
            .copied()
            .collect();
        for pos in out_of_view {
            if let Some(t) = tab.tiles.remove(&pos) {
                let _ = release.push(t);
            }
        }
        if !release.as_slice().is_empty() {
            self.send_renderer(id, ToRenderer::TilesReleased(release));
        }
        if ti == self.active {
            let c = self.content_rect();
            let d = PxRect::new(
                damage.x.div_euclid(64),
                damage.y.div_euclid(64).saturating_add(c.y),
                (damage.width.max(0) as u32).div_ceil(64) + 1,
                (damage.height.max(0) as u32).div_ceil(64) + 1,
            );
            let d = intersect(d, c);
            // A moved scroll offset changes every pixel of the page area.
            let r = if scrolled { c } else { d };
            if !is_empty(r) {
                self.out.push(ShellEffect::Redraw(r));
            }
        }
    }

    // ---- Network ---------------------------------------------------------------------

    fn net_message(&mut self, msg: FromNet) {
        match msg {
            FromNet::Response {
                req,
                url,
                status,
                headers,
                body,
                orb_blocked: _,
            } => {
                let Some(r) = self.net.get(&req) else {
                    return;
                };
                let purpose = r.purpose;
                let (mime, charset) = content_type(headers.as_slice());
                let final_url = Url::parse(url.as_str()).ok().map(|u| u.as_str().to_owned());
                let meta = ResponseMeta {
                    status,
                    url: BoundedString::truncated(final_url.as_deref().unwrap_or("")),
                    mime: BoundedString::truncated(&mime),
                    charset: charset.map(|c| BoundedString::truncated(&c)),
                };
                if let Some(r) = self.net.get_mut(&req) {
                    r.body = Some(body);
                }
                self.bodies.insert(body, req);
                match purpose {
                    NetPurpose::Document { tab } => {
                        let Some(ti) = self.tab_index(tab) else {
                            return self.drop_net_request(req, true);
                        };
                        if final_url.is_none() {
                            self.drop_net_request(req, true);
                            return self.fail_navigation(ti, "The server sent an invalid address.");
                        }
                        self.start_document(ti, req, meta);
                    }
                    NetPurpose::Resource { .. } => {
                        if let Some(r) = self.net.get_mut(&req) {
                            r.meta = Some(meta);
                        }
                    }
                }
            }
            FromNet::BodyChunk { body, bytes } => {
                let Some(&req) = self.bodies.get(&body) else {
                    return;
                };
                // Wave A's network shares no memory with the browser: regions are not used.
                let Bytes::Inline(data) = bytes else {
                    return;
                };
                let Some(r) = self.net.get_mut(&req) else {
                    return;
                };
                match r.purpose {
                    NetPurpose::Document { tab } => {
                        let target = self.tab_index(tab).and_then(|ti| {
                            let t = &self.tabs[ti];
                            let p = t.loading.as_ref().filter(|p| p.net_req == req)?;
                            Some((t.renderer?, p.renderer_body?))
                        });
                        if let Some((rid, rbody)) = target {
                            self.send_renderer(
                                rid,
                                ToRenderer::BodyChunk {
                                    body: rbody,
                                    bytes: Bytes::Inline(data),
                                },
                            );
                        }
                    }
                    NetPurpose::Resource { .. } => {
                        if r.bytes.len() + data.as_slice().len() > MAX_RESOURCE_BYTES {
                            r.too_large = true;
                            r.bytes = Vec::new();
                        } else if !r.too_large {
                            r.bytes.extend_from_slice(data.as_slice());
                        }
                    }
                }
            }
            FromNet::BodyEnd { body } => {
                let Some(req) = self.bodies.remove(&body) else {
                    return;
                };
                let Some(r) = self.net.remove(&req) else {
                    return;
                };
                match r.purpose {
                    NetPurpose::Document { tab } => {
                        let target = self.tab_index(tab).and_then(|ti| {
                            let t = &self.tabs[ti];
                            let p = t.loading.as_ref().filter(|p| p.net_req == req)?;
                            Some((t.renderer?, p.renderer_body?))
                        });
                        if let Some((rid, rbody)) = target {
                            self.send_renderer(rid, ToRenderer::BodyEnd { body: rbody });
                        }
                    }
                    NetPurpose::Resource {
                        renderer,
                        req: rreq,
                    } => {
                        self.deliver_resource(renderer, rreq, r);
                    }
                }
            }
            FromNet::Failed { req, error } => {
                let Some(r) = self.net.remove(&req) else {
                    return;
                };
                if let Some(b) = r.body {
                    self.bodies.remove(&b);
                }
                match r.purpose {
                    NetPurpose::Document { tab } => {
                        if let Some(ti) = self.tab_index(tab) {
                            if self.tabs[ti]
                                .loading
                                .as_ref()
                                .is_some_and(|p| p.net_req == req)
                            {
                                self.fail_navigation(ti, net_reason(error));
                            }
                        }
                    }
                    NetPurpose::Resource {
                        renderer,
                        req: rreq,
                    } => {
                        if let Some(c) = self.channels.get_mut(&renderer) {
                            c.outstanding = c.outstanding.saturating_sub(1);
                        }
                        let error = match error {
                            NetError::Blocked => ResourceError::Blocked,
                            NetError::TooLarge => ResourceError::TooLarge,
                            NetError::Cancelled => ResourceError::Cancelled,
                            _ => ResourceError::Network,
                        };
                        if self.channels.contains_key(&renderer) {
                            self.send_renderer(
                                renderer,
                                ToRenderer::ResourceFailed { req: rreq, error },
                            );
                        }
                    }
                }
            }
            // The download bar arrives in wave B.
            FromNet::DownloadProgress { .. } => {}
        }
    }

    fn deliver_resource(&mut self, renderer: RendererId, req: ReqId, r: NetRequest) {
        let Some(c) = self.channels.get_mut(&renderer) else {
            return;
        };
        c.outstanding = c.outstanding.saturating_sub(1);
        let msg = match (r.meta, r.too_large) {
            (Some(meta), false) => {
                let bytes = if r.bytes.len() <= patina_ipc::MAX_INLINE_BYTES {
                    BoundedVec::new(r.bytes).map(Bytes::Inline)
                } else {
                    let len = u32::try_from(r.bytes.len()).ok();
                    c.memory
                        .put_blob(&r.bytes)
                        .zip(len)
                        .map(|(shm, len)| Bytes::Shared { shm, len })
                };
                match bytes {
                    Some(bytes) => ToRenderer::ResourceData { req, meta, bytes },
                    None => ToRenderer::ResourceFailed {
                        req,
                        error: ResourceError::TooLarge,
                    },
                }
            }
            (_, true) => ToRenderer::ResourceFailed {
                req,
                error: ResourceError::TooLarge,
            },
            (None, false) => ToRenderer::ResourceFailed {
                req,
                error: ResourceError::Network,
            },
        };
        self.send_renderer(renderer, msg);
    }

    /// Response headers of a document arrived: hand the navigation to the tab's renderer.
    fn start_document(&mut self, ti: usize, req: ReqId, meta: ResponseMeta) {
        let current = self.tabs[ti]
            .loading
            .as_ref()
            .is_some_and(|p| p.net_req == req);
        if !current {
            return self.drop_net_request(req, true);
        }
        // One renderer per site (design §13.2): a document of another site gets a new one.
        let site = renderer_site(meta.url.as_str());
        let current = self.tabs[ti]
            .renderer
            .filter(|r| self.channels.get(r).is_some_and(|c| c.site == site));
        let rid = match current {
            Some(r) => r,
            None => {
                if let Some(old) = self.tabs[ti].renderer {
                    self.close_renderer(old);
                    if ti == self.active {
                        self.redraw_all();
                    }
                }
                match self.spawn(ti, &site) {
                    Some(r) => r,
                    None => {
                        self.drop_net_request(req, true);
                        return self.fail_navigation(ti, "The page could not be shown.");
                    }
                }
            }
        };
        let Some(c) = self.channels.get_mut(&rid) else {
            return;
        };
        let nav = NavId(c.next_nav);
        c.next_nav = c.next_nav.wrapping_add(1).max(1);
        let body = BodyId(c.next_body);
        c.next_body = c.next_body.wrapping_add(1).max(1);
        c.doc_url = meta.url.as_str().to_owned();
        if let Some(p) = self.tabs[ti].loading.as_mut() {
            p.nav = Some(nav);
            p.renderer_body = Some(body);
        }
        self.send_renderer(rid, ToRenderer::Navigate { nav, meta, body });
    }

    // ---- Navigation ------------------------------------------------------------------

    /// Start loading `url` in tab `ti`.
    fn navigate(
        &mut self,
        ti: usize,
        url: String,
        kind: NavKind,
        method: NetMethod,
        body: Option<Vec<u8>>,
    ) {
        if ti >= self.tabs.len() {
            return;
        }
        self.cancel_loading(ti, false);
        if ti == self.active {
            self.prompt = None;
            self.address.set(&url);
            if self.focus == Focus::Address {
                self.focus = Focus::Content;
            }
        }
        let Ok(u) = Url::parse(&url) else {
            return self.fail_now(ti, &url, "This is not a valid web address.", kind);
        };
        match u.scheme() {
            "http" | "https" | "file" => {}
            "about" if u.as_str() == "about:blank" => {
                self.commit_with_kind(ti, u.as_str(), "", TabContent::Blank, kind);
                return;
            }
            _ => {
                return self.fail_now(
                    ti,
                    u.as_str(),
                    "This kind of address cannot be opened.",
                    kind,
                );
            }
        }
        // A tab without a renderer gets one now, for the site asked for, so it starts while
        // the request runs; `start_document` switches it if the response is of another site.
        if self.tabs[ti].renderer.is_none() {
            let site = renderer_site(u.as_str());
            self.spawn(ti, &site);
        }
        let req = self.new_net_request(NetPurpose::Document {
            tab: self.tabs[ti].id,
        });
        self.out.push(ShellEffect::ToNet(ToNet::Fetch {
            req,
            url: BoundedString::truncated(u.as_str()),
            method,
            headers: BoundedVec::default(),
            body: body.and_then(BoundedVec::new),
            destination: Destination::Document,
            top_level_site: origin_of(u.as_str()),
            initiator_site: None,
            credentials: Credentials::Include,
        }));
        self.tabs[ti].loading = Some(PendingNav {
            url: u.as_str().to_owned(),
            kind,
            net_req: req,
            nav: None,
            renderer_body: None,
        });
        if ti == self.active {
            self.set_title();
            self.redraw_chrome();
        }
    }

    /// Cancel the tab's navigation. With `show_partial` (Stop), a body the renderer already
    /// started is ended so it shows what arrived, and the tab waits for that commit; otherwise
    /// (replaced by another navigation, tab closing) a late commit of it is ignored.
    fn cancel_loading(&mut self, ti: usize, show_partial: bool) {
        let Some(p) = self.tabs.get_mut(ti).and_then(|t| t.loading.take()) else {
            return;
        };
        let receiving = self.net.contains_key(&p.net_req);
        if receiving {
            self.drop_net_request(p.net_req, true);
        }
        let Some(rid) = self.tabs[ti].renderer else {
            return;
        };
        let (Some(nav), Some(body)) = (p.nav, p.renderer_body) else {
            return;
        };
        if show_partial {
            if receiving {
                self.send_renderer(rid, ToRenderer::BodyEnd { body });
            }
            // `ReqId(0)` is never issued: no network event matches it any more.
            self.tabs[ti].loading = Some(PendingNav {
                net_req: ReqId(0),
                ..p
            });
        } else if let Some(c) = self.channels.get_mut(&rid) {
            if c.stale_navs.len() >= MAX_STALE_NAVS {
                c.stale_navs.remove(0);
            }
            c.stale_navs.push(nav);
        }
    }

    fn fail_now(&mut self, ti: usize, url: &str, reason: &str, kind: NavKind) {
        let content = TabContent::Error {
            url: url.to_owned(),
            reason: reason.to_owned(),
        };
        self.commit_with_kind(ti, url, "", content, kind);
    }

    fn fail_navigation(&mut self, ti: usize, reason: &str) {
        let Some(p) = self.tabs.get_mut(ti).and_then(|t| t.loading.take()) else {
            return;
        };
        self.fail_now(ti, &p.url, reason, p.kind);
    }

    /// A navigation committed (by the renderer, or a browser page).
    fn commit(&mut self, ti: usize, url: &str, title: &str, content: TabContent) {
        let kind = self.tabs[ti]
            .loading
            .take()
            .map_or(NavKind::New, |p| p.kind);
        self.commit_with_kind(ti, url, title, content, kind);
    }

    fn commit_with_kind(
        &mut self,
        ti: usize,
        url: &str,
        title: &str,
        content: TabContent,
        kind: NavKind,
    ) {
        let Some(tab) = self.tabs.get_mut(ti) else {
            return;
        };
        tab.loading = None;
        match kind {
            NavKind::New => tab.history.push(url, title),
            NavKind::History(i) => tab.history.go_to(i, url, title),
            NavKind::Reload => tab.history.replace_current(Some(url), title),
        }
        if tab.history.current().is_none() {
            tab.history.push(url, title);
        }
        tab.url = url.to_owned();
        tab.title = title.to_owned();
        tab.find = (0, 0);
        let leaving_page = content != TabContent::Page;
        tab.content = content;
        if leaving_page && !tab.tiles.is_empty() {
            let tiles: Vec<TileId> = std::mem::take(&mut tab.tiles).into_values().collect();
            if let (Some(rid), Some(v)) = (tab.renderer, BoundedVec::new(tiles)) {
                self.send_renderer(rid, ToRenderer::TilesReleased(v));
            }
        }
        if ti == self.active {
            if !self.address.focused {
                self.address.set(url);
            }
            // A new document in the focused content area has the keyboard.
            if self.focus == Focus::Content {
                self.forward_input(InputEvent::FocusIn);
            }
            self.set_title();
            self.redraw_all();
        }
    }

    fn go_history(&mut self, ti: usize, delta: i64) {
        let Some(t) = self.tabs.get(ti) else {
            return;
        };
        let target = i64::try_from(t.history.index()).unwrap_or(0) + delta;
        let Some(entry) = usize::try_from(target)
            .ok()
            .and_then(|i| t.history.get(i).map(|e| (i, e.url.clone())))
        else {
            return;
        };
        if delta < 0 && !t.history.can_back() || delta > 0 && !t.history.can_forward() {
            return;
        }
        self.navigate(ti, entry.1, NavKind::History(entry.0), NetMethod::Get, None);
    }

    fn reload(&mut self, ti: usize) {
        let Some(t) = self.tabs.get(ti) else {
            return;
        };
        let Some(url) = t.history.current().map(|e| e.url.clone()) else {
            return;
        };
        if t.content == TabContent::Crashed {
            if let Some(r) = t.renderer {
                self.close_renderer(r);
            }
        }
        self.navigate(ti, url, NavKind::Reload, NetMethod::Get, None);
    }

    fn stop(&mut self, ti: usize) {
        if self.tabs.get(ti).is_some_and(|t| t.loading.is_some()) {
            self.cancel_loading(ti, true);
            if ti == self.active {
                self.set_title();
                self.redraw_chrome();
            }
        }
    }

    /// The address bar's text was submitted.
    fn submit(&mut self, text: &str) {
        match classify(text) {
            Typed::Nothing => {}
            Typed::Open(url) => {
                let ti = self.active;
                self.navigate(ti, url, NavKind::New, NetMethod::Get, None);
            }
            Typed::Ask(url) => {
                self.prompt = Some(url);
                self.redraw_chrome();
            }
            Typed::Invalid => {
                let ti = self.active;
                let t = text.trim().to_owned();
                self.cancel_loading(ti, false);
                self.address.focused = false;
                self.focus = Focus::Content;
                self.fail_now(ti, &t, "This is not a valid web address.", NavKind::New);
            }
        }
    }

    // ---- Tabs ------------------------------------------------------------------------

    /// Open a tab at the end of the strip; returns its index.
    fn open_tab(&mut self, url: Option<String>, activate: bool) -> Option<usize> {
        if self.tabs.len() >= MAX_TABS {
            return None;
        }
        let id = TabId(self.next_tab);
        self.next_tab = self.next_tab.wrapping_add(1).max(1);
        self.tabs.push(Tab::new(id));
        let ti = self.tabs.len() - 1;
        if activate {
            self.activate(ti);
        } else {
            self.redraw_chrome();
        }
        if let Some(u) = url {
            self.navigate(ti, u, NavKind::New, NetMethod::Get, None);
        }
        Some(ti)
    }

    fn activate(&mut self, ti: usize) {
        if ti >= self.tabs.len() {
            return;
        }
        let old = self.active;
        if old != ti {
            if let Some(r) = self.tabs.get(old).and_then(|t| t.renderer) {
                self.send_renderer(r, ToRenderer::SetLifecycle(Lifecycle::Background));
            }
            if let Some(r) = self.tabs[ti].renderer {
                self.send_renderer(r, ToRenderer::SetLifecycle(Lifecycle::Active));
            }
        }
        self.active = ti;
        self.prompt = None;
        self.drag = None;
        self.capture = false;
        let t = &self.tabs[ti];
        let shown = t.loading.as_ref().map_or(t.url.clone(), |p| p.url.clone());
        self.address.set(&shown);
        if t.content == TabContent::NewTab && t.loading.is_none() {
            self.address.focus_all();
            self.focus = Focus::Address;
        } else {
            self.focus = Focus::Content;
        }
        self.set_title();
        self.redraw_all();
    }

    fn close_tab(&mut self, ti: usize) {
        if ti >= self.tabs.len() {
            return;
        }
        self.cancel_loading(ti, false);
        if let Some(r) = self.tabs[ti].renderer {
            self.close_renderer(r);
        }
        let docs: Vec<ReqId> = self
            .net
            .iter()
            .filter(|(_, r)| {
                r.purpose
                    == NetPurpose::Document {
                        tab: self.tabs[ti].id,
                    }
            })
            .map(|(k, _)| *k)
            .collect();
        for req in docs {
            self.drop_net_request(req, true);
        }
        self.tabs.remove(ti);
        if self.tabs.is_empty() {
            self.active = 0;
            self.out.push(ShellEffect::Exit);
            return;
        }
        if ti < self.active {
            self.active -= 1;
            self.redraw_chrome();
        } else if ti == self.active {
            // The tab to the right takes its place (or the new last tab).
            self.active = usize::MAX;
            self.activate(ti.min(self.tabs.len() - 1));
        } else {
            self.redraw_chrome();
        }
    }

    /// Group bounds of tab `ti`: pinned tabs stay before unpinned ones.
    fn group(&self, ti: usize) -> (usize, usize) {
        let n_pinned = self.tabs.iter().filter(|t| t.pinned).count();
        if self.tabs.get(ti).is_some_and(|t| t.pinned) {
            (0, n_pinned.saturating_sub(1))
        } else {
            (n_pinned, self.tabs.len().saturating_sub(1))
        }
    }

    fn move_tab(&mut self, ti: usize, to: usize) {
        if ti >= self.tabs.len() {
            return;
        }
        let (lo, hi) = self.group(ti);
        let to = to.clamp(lo, hi);
        if to == ti {
            return;
        }
        let active = self.tabs.get(self.active).map(|t| t.id);
        let t = self.tabs.remove(ti);
        self.tabs.insert(to, t);
        if let Some(i) = active.and_then(|a| self.tab_index(a)) {
            self.active = i;
        }
        self.redraw_chrome();
    }

    fn pin(&mut self, ti: usize, pinned: bool) {
        if self.tabs.get(ti).is_none_or(|t| t.pinned == pinned) {
            return;
        }
        let active = self.tabs.get(self.active).map(|t| t.id);
        let mut t = self.tabs.remove(ti);
        t.pinned = pinned;
        let at = self.tabs.iter().filter(|t| t.pinned).count();
        self.tabs.insert(at, t);
        if let Some(i) = active.and_then(|a| self.tab_index(a)) {
            self.active = i;
        }
        self.redraw_chrome();
    }

    // ---- Events ----------------------------------------------------------------------

    fn resize(&mut self, s: Size) {
        let s = Size::new(
            s.width.clamp(1, MAX_WINDOW_SIDE),
            s.height.clamp(1, MAX_WINDOW_SIDE),
        );
        if s == self.size {
            return;
        }
        self.size = s;
        let (w, h) = self.viewport();
        let renderers: Vec<RendererId> = self.tabs.iter().filter_map(|t| t.renderer).collect();
        for r in renderers {
            // A larger window needs more tiles; they are granted before the new size.
            self.grant_for_window(r);
            self.send_renderer(
                r,
                ToRenderer::Resize {
                    width: w,
                    height: h,
                    scale_64: 64,
                },
            );
        }
        self.redraw_all();
    }

    fn tick(&mut self, t: Monotonic) {
        self.now = t;
        let frame = t.0 / 50;
        if self
            .tabs
            .get(self.active)
            .is_some_and(|t| t.loading.is_some())
            && frame != self.last_anim
        {
            self.last_anim = frame;
            self.redraw_chrome();
        } else if self.tabs.iter().any(|t| t.loading.is_some()) && frame != self.last_anim {
            self.last_anim = frame;
            let r = PxRect::new(0, 0, self.size.width, chrome::TAB_STRIP_H);
            self.out.push(ShellEffect::Redraw(r));
        }
    }

    fn layout(&self) -> (Layout, Vec<bool>) {
        let pinned: Vec<bool> = self.tabs.iter().map(|t| t.pinned).collect();
        (Layout::new(self.size.width, &pinned), pinned)
    }

    /// `pos` translated from window to the page's viewport.
    fn to_page(&self, pos: IpcPoint) -> IpcPoint {
        IpcPoint {
            x: pos.x,
            y: pos.y.saturating_sub((CHROME_H as i32) * 64),
        }
    }

    fn forward_input(&mut self, ev: InputEvent) {
        if let Some(r) = self.active_page_renderer() {
            self.send_renderer(r, ToRenderer::Input(ev));
        }
    }

    fn set_focus(&mut self, f: Focus) {
        if self.focus == f {
            return;
        }
        if self.focus == Focus::Content {
            self.forward_input(InputEvent::FocusOut);
        }
        self.focus = f;
        match f {
            Focus::Content => {
                if self.address.focused {
                    let url = self.address_url();
                    self.address.set(&url);
                }
                self.forward_input(InputEvent::FocusIn);
            }
            Focus::Address => {
                if !self.address.focused {
                    self.address.focus_all();
                }
            }
        }
        self.redraw_chrome();
    }

    /// What the address bar shows when not edited.
    fn address_url(&self) -> String {
        self.tabs.get(self.active).map_or_else(String::new, |t| {
            t.loading.as_ref().map_or(t.url.clone(), |p| p.url.clone())
        })
    }

    fn input(&mut self, ev: UiInput) {
        match ev {
            InputEvent::PointerDown {
                pos,
                button,
                click_count,
                mods,
            } => {
                let (x, y) = (pos.x.div_euclid(64), pos.y.div_euclid(64));
                let (layout, pinned) = self.layout();
                let hit = layout.hit(x, y, &pinned, self.active, self.prompt.is_some());
                if self.prompt.is_some()
                    && !matches!(
                        hit,
                        Hit::Prompt | Hit::PromptOpen | Hit::PromptCancel | Hit::Address
                    )
                {
                    self.prompt = None;
                    self.redraw_all();
                }
                match hit {
                    Hit::Content => {
                        self.set_focus(Focus::Content);
                        self.capture = true;
                        self.pointer_in_content = true;
                        let p = self.to_page(pos);
                        self.forward_input(InputEvent::PointerDown {
                            pos: p,
                            button,
                            click_count,
                            mods,
                        });
                    }
                    Hit::Tab(i) => {
                        if button == MouseButton::Middle {
                            self.close_tab(i);
                        } else {
                            if i != self.active {
                                self.activate(i);
                            }
                            if button == MouseButton::Primary {
                                self.drag = self.tabs.get(i).map(|t| t.id);
                            }
                        }
                    }
                    Hit::TabClose(i) => self.close_tab(i),
                    Hit::NewTab => self.command(Command::NewTab),
                    Hit::Back => self.go_history(self.active, -1),
                    Hit::Forward => self.go_history(self.active, 1),
                    Hit::Reload => {
                        if self
                            .tabs
                            .get(self.active)
                            .is_some_and(|t| t.loading.is_some())
                        {
                            self.stop(self.active);
                        } else {
                            self.reload(self.active);
                        }
                    }
                    Hit::Address => {
                        if self.focus == Focus::Address && self.address.focused {
                            self.address.all_selected = false;
                            self.redraw_chrome();
                        } else {
                            self.set_focus(Focus::Address);
                        }
                    }
                    Hit::PromptOpen => self.command(Command::AcceptPrompt),
                    Hit::PromptCancel => self.command(Command::DismissPrompt),
                    Hit::Prompt | Hit::Chrome => {}
                }
            }
            InputEvent::PointerMove { pos, buttons, mods } => {
                let (x, y) = (pos.x.div_euclid(64), pos.y.div_euclid(64));
                if let Some(id) = self.drag {
                    if buttons & 1 != 0 {
                        let (layout, _) = self.layout();
                        if let (Some(slot), Some(ti)) = (layout.slot_at(x), self.tab_index(id)) {
                            self.move_tab(ti, slot);
                        }
                        return;
                    }
                    self.drag = None;
                }
                let in_content = y >= CHROME_H as i32;
                if self.capture || in_content {
                    self.pointer_in_content = true;
                    let p = self.to_page(pos);
                    self.forward_input(InputEvent::PointerMove {
                        pos: p,
                        buttons,
                        mods,
                    });
                } else if self.pointer_in_content {
                    self.pointer_in_content = false;
                    self.out.push(ShellEffect::SetCursor(CursorKind::Default));
                }
            }
            InputEvent::PointerUp { pos, button, mods } => {
                self.drag = None;
                if self.capture {
                    self.capture = false;
                    let p = self.to_page(pos);
                    self.forward_input(InputEvent::PointerUp {
                        pos: p,
                        button,
                        mods,
                    });
                }
            }
            InputEvent::Wheel {
                pos,
                delta_x,
                delta_y,
                mode,
                mods,
            } => {
                if pos.y.div_euclid(64) >= CHROME_H as i32 {
                    let p = self.to_page(pos);
                    self.forward_input(InputEvent::Wheel {
                        pos: p,
                        delta_x,
                        delta_y,
                        mode,
                        mods,
                    });
                }
            }
            InputEvent::KeyDown { key, repeat, mods } => self.key_down(key, repeat, mods),
            InputEvent::KeyUp { key, mods } => {
                if self.focus == Focus::Content {
                    self.forward_input(InputEvent::KeyUp { key, mods });
                }
            }
            InputEvent::Text(t) => {
                if self.focus == Focus::Address {
                    if self.prompt.take().is_some() {
                        self.redraw_all();
                    }
                    self.address.insert(t.as_str());
                    self.redraw_chrome();
                } else {
                    self.forward_input(InputEvent::Text(t));
                }
            }
            InputEvent::FocusIn | InputEvent::FocusOut => {
                if self.focus == Focus::Content {
                    self.forward_input(ev);
                }
            }
        }
    }

    /// A browser shortcut for this key, caught before the page sees it (design §5).
    fn shortcut(&self, key: &Key, mods: Modifiers) -> Option<Command> {
        let ctrl = mods.has(Modifiers::CTRL) || mods.has(Modifiers::META);
        let shift = mods.has(Modifiers::SHIFT);
        let alt = mods.has(Modifiers::ALT);
        let active = self.tabs.get(self.active).map(|t| t.id).unwrap_or_default();
        match key {
            Key::Character(c) => {
                let c = c.as_str().to_ascii_lowercase();
                match c.as_str() {
                    "t" if ctrl => Some(Command::NewTab),
                    "w" if ctrl => Some(Command::CloseTab(active)),
                    "l" if ctrl => Some(Command::FocusAddress),
                    "d" if alt && !ctrl => Some(Command::FocusAddress),
                    "r" if ctrl => Some(Command::Reload),
                    "c" if ctrl => Some(Command::Copy),
                    "x" if ctrl => Some(Command::Cut),
                    "v" if ctrl => Some(Command::Paste),
                    "a" if ctrl => Some(Command::SelectAll),
                    d if ctrl && d.len() == 1 && ("1"..="9").contains(&d) => {
                        let n = d.as_bytes().first().map_or(1, |b| usize::from(b - b'0'));
                        let i = if n == 9 {
                            self.tabs.len().saturating_sub(1)
                        } else {
                            n - 1
                        };
                        self.tabs.get(i).map(|t| Command::ActivateTab(t.id))
                    }
                    _ => None,
                }
            }
            Key::Named(n) => match n {
                NamedKey::F(5) => Some(Command::Reload),
                NamedKey::F(6) => Some(Command::FocusAddress),
                NamedKey::Tab if ctrl && shift => Some(Command::PreviousTab),
                NamedKey::Tab if ctrl => Some(Command::NextTab),
                NamedKey::PageDown if ctrl => Some(Command::NextTab),
                NamedKey::PageUp if ctrl => Some(Command::PreviousTab),
                NamedKey::ArrowLeft if alt => Some(Command::Back),
                NamedKey::ArrowRight if alt => Some(Command::Forward),
                _ => None,
            },
            Key::Unidentified => None,
        }
    }

    fn key_down(&mut self, key: Key, repeat: bool, mods: Modifiers) {
        if let Some(c) = self.shortcut(&key, mods) {
            return self.command(c);
        }
        let ctrl = mods.has(Modifiers::CTRL) || mods.has(Modifiers::META);
        if ctrl && matches!(&key, Key::Character(c) if c.as_str().eq_ignore_ascii_case("f")) {
            // Find in page: the find bar comes with wave B; the shortcut is still the
            // browser's.
            return;
        }
        if self.focus == Focus::Address {
            let Key::Named(n) = key else {
                return;
            };
            let edit = match n {
                NamedKey::Enter => {
                    if self.prompt.is_some() {
                        return self.command(Command::AcceptPrompt);
                    }
                    let text = self.address.text.clone();
                    return self.submit(&text);
                }
                NamedKey::Escape => {
                    if self.prompt.is_some() {
                        return self.command(Command::DismissPrompt);
                    }
                    let url = self.address_url();
                    self.address.set(&url);
                    self.focus = Focus::Content;
                    self.forward_input(InputEvent::FocusIn);
                    self.redraw_chrome();
                    return;
                }
                NamedKey::Backspace => EditKey::Backspace,
                NamedKey::Delete => EditKey::Delete,
                NamedKey::ArrowLeft => EditKey::Left,
                NamedKey::ArrowRight => EditKey::Right,
                NamedKey::Home | NamedKey::ArrowUp => EditKey::Home,
                NamedKey::End | NamedKey::ArrowDown => EditKey::End,
                _ => return,
            };
            self.address.key(edit);
            self.redraw_chrome();
            return;
        }
        if key == Key::Named(NamedKey::Escape)
            && self
                .tabs
                .get(self.active)
                .is_some_and(|t| t.loading.is_some())
        {
            return self.stop(self.active);
        }
        self.forward_input(InputEvent::KeyDown { key, repeat, mods });
    }

    fn ime(&mut self, ev: ImeEvent) {
        match (self.focus, ev) {
            (Focus::Address, ImeEvent::Commit(t)) => {
                self.address.insert(&t);
                self.redraw_chrome();
            }
            // Preedit in the address bar is drawn by the input method's own window in wave A.
            (Focus::Address, ImeEvent::Preedit { .. }) => {}
            (Focus::Content, ImeEvent::Commit(t)) => {
                if let Some(r) = self.active_page_renderer() {
                    self.send_renderer(r, ToRenderer::ImeCommit(BoundedString::truncated(&t)));
                }
            }
            (Focus::Content, ImeEvent::Preedit { text, cursor }) => {
                if let Some(r) = self.active_page_renderer() {
                    let msg = ToRenderer::ImeSetComposition {
                        text: BoundedString::truncated(&text),
                        cursor,
                    };
                    self.send_renderer(r, msg);
                }
            }
        }
    }

    fn command(&mut self, c: Command) {
        match c {
            Command::NewTab => {
                self.open_tab(None, true);
            }
            Command::OpenInNewTab(text) => {
                if let Some(ti) = self.open_tab(None, true) {
                    self.active = ti;
                    self.submit(&text);
                }
            }
            Command::CloseTab(id) => {
                if let Some(i) = self.tab_index(id) {
                    self.close_tab(i);
                }
            }
            Command::ActivateTab(id) => {
                if let Some(i) = self.tab_index(id) {
                    if i != self.active {
                        self.activate(i);
                    }
                }
            }
            Command::NextTab | Command::PreviousTab => {
                let n = self.tabs.len();
                if n > 1 {
                    let i = if c == Command::NextTab {
                        (self.active + 1) % n
                    } else {
                        (self.active + n - 1) % n
                    };
                    self.activate(i);
                }
            }
            Command::MoveTab { tab, index } => {
                if let Some(i) = self.tab_index(tab) {
                    self.move_tab(i, index);
                }
            }
            Command::PinTab { tab, pinned } => {
                if let Some(i) = self.tab_index(tab) {
                    self.pin(i, pinned);
                }
            }
            Command::Navigate(text) => self.submit(&text),
            Command::Back => self.go_history(self.active, -1),
            Command::Forward => self.go_history(self.active, 1),
            Command::Reload => self.reload(self.active),
            Command::Stop => self.stop(self.active),
            Command::FocusAddress => {
                self.set_focus(Focus::Address);
                self.address.focus_all();
                self.redraw_chrome();
            }
            Command::AcceptPrompt => {
                if let Some(url) = self.prompt.take() {
                    let ti = self.active;
                    self.redraw_all();
                    self.navigate(ti, url, NavKind::New, NetMethod::Get, None);
                }
            }
            Command::DismissPrompt => {
                if self.prompt.take().is_some() {
                    self.redraw_all();
                }
            }
            Command::Copy | Command::Cut => {
                if self.focus == Focus::Address {
                    let text = if c == Command::Cut {
                        let t = self.address.cut();
                        self.redraw_chrome();
                        t
                    } else {
                        self.address.selected_text().to_owned()
                    };
                    if !text.is_empty() {
                        self.out.push(ShellEffect::ClipboardWrite(text));
                    }
                } else if let Some(r) = self.active_page_renderer() {
                    let n = self.copies_pending.entry(r).or_insert(0);
                    *n = n.saturating_add(1).min(MAX_COPIES_PENDING);
                    let cmd = if c == Command::Cut {
                        EditCommand::Cut
                    } else {
                        EditCommand::Copy
                    };
                    self.send_renderer(r, ToRenderer::Edit(cmd));
                }
            }
            Command::Paste => {
                self.paste_target = Some(self.focus);
                self.out.push(ShellEffect::ClipboardRead);
            }
            Command::ClipboardText(text) => match self.paste_target.take() {
                Some(Focus::Address) => {
                    self.address.insert(&text);
                    self.redraw_chrome();
                }
                Some(Focus::Content) => {
                    if let Some(r) = self.active_page_renderer() {
                        let msg =
                            ToRenderer::Edit(EditCommand::Paste(BoundedString::truncated(&text)));
                        self.send_renderer(r, msg);
                    }
                }
                None => {}
            },
            Command::SelectAll => {
                if self.focus == Focus::Address {
                    self.address.all_selected = !self.address.text.is_empty();
                    self.redraw_chrome();
                } else if let Some(r) = self.active_page_renderer() {
                    self.send_renderer(r, ToRenderer::Edit(EditCommand::SelectAll));
                }
            }
            Command::Quit => self.out.push(ShellEffect::Exit),
        }
    }

    // ---- Drawing ---------------------------------------------------------------------

    /// Draw the window into `out` (sized like the window; other sizes draw what fits), only
    /// inside `damage`: the active tab's tiles or browser page, then the chrome on top.
    pub fn composite(&mut self, out: &mut Canvas, damage: DamageRect) {
        let bounds = PxRect::new(0, 0, out.width, out.height);
        let clip = intersect(intersect(damage, bounds), self.full());
        if is_empty(clip) {
            return;
        }
        let content = self.content_rect();
        let area = intersect(clip, content);
        if !is_empty(area) {
            self.composite_content(out, content, area);
        }
        let tabs: Vec<TabView> = self
            .tabs
            .iter()
            .map(|t| TabView {
                title: t.display_title(),
                pinned: t.pinned,
                loading: t.loading.is_some(),
                has_page: t.content != TabContent::NewTab,
            })
            .collect();
        let (can_back, can_forward, loading) =
            self.tabs
                .get(self.active)
                .map_or((false, false, false), |t| {
                    (
                        t.history.can_back(),
                        t.history.can_forward(),
                        t.loading.is_some(),
                    )
                });
        let view = ChromeView {
            tabs: &tabs,
            active: self.active,
            can_back,
            can_forward,
            loading,
            address: &self.address,
            prompt: self.prompt.as_deref(),
            now: self.now.0,
        };
        chrome::draw_chrome(out, &view, &mut self.fonts, clip);
    }

    fn composite_content(&mut self, out: &mut Canvas, content: PxRect, area: PxRect) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let page = match &tab.content {
            TabContent::Page => None,
            TabContent::NewTab => Some(BrowserPage::NewTab),
            TabContent::Blank => Some(BrowserPage::Blank),
            TabContent::Error { url, reason } => Some(BrowserPage::Error { url, reason }),
            TabContent::Crashed => Some(BrowserPage::Crashed),
        };
        if let Some(p) = page {
            chrome::draw_page(out, content, &p, &mut self.fonts, area);
            return;
        }
        out.fill_rect_px(
            area.x,
            area.y,
            area.width.min(i32::MAX as u32) as i32,
            area.height.min(i32::MAX as u32) as i32,
            patina_gfx::Rgba::WHITE,
        );
        let Some(ch) = tab.renderer.and_then(|r| self.channels.get(&r)) else {
            return;
        };
        let side = TILE_SIDE as i32;
        for (&(tx, ty), id) in &tab.tiles {
            let Some(&shm) = ch.granted.get(id) else {
                continue;
            };
            let x = i64::from(tx) - i64::from(tab.scroll.0);
            let y = i64::from(ty) - i64::from(tab.scroll.1) + i64::from(content.y);
            if x >= i64::from(i32::MAX)
                || y >= i64::from(i32::MAX)
                || x < -i64::from(side)
                || y < -i64::from(side)
            {
                continue;
            }
            let dest = PxRect::new(x as i32, y as i32, TILE_SIDE, TILE_SIDE);
            let vis = intersect(dest, area);
            if is_empty(vis) {
                continue;
            }
            ch.memory.with_tile(shm, |px| blit(out, px, dest, vis));
        }
    }
}

/// Source-over `tile` (placed at `dest`) onto `out`, only inside `vis`.
fn blit(out: &mut Canvas, tile: &[u32], dest: PxRect, vis: PxRect) {
    let stride = out.width as usize;
    let side = TILE_SIDE as usize;
    let w = vis.width as usize;
    for row in 0..vis.height as usize {
        let oy = vis.y as usize + row;
        let ty = (vis.y - dest.y) as usize + row;
        let tx = (vis.x - dest.x) as usize;
        let (Some(src), Some(dst)) = (
            tile.get(ty * side + tx..ty * side + tx + w),
            out.pixels
                .get_mut(oy * stride + vis.x as usize..oy * stride + vis.x as usize + w),
        ) else {
            continue;
        };
        for (d, s) in dst.iter_mut().zip(src) {
            *d = over(*d, *s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_over() {
        assert_eq!(over(0xFF00_0000, 0xFF12_3456), 0xFF12_3456);
        assert_eq!(over(0xFF12_3456, 0), 0xFF12_3456);
        // 50% white over black.
        assert_eq!(over(0xFF00_0000, 0x8080_8080), 0xFF80_8080);
    }
}
