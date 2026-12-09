//! [`Browser`]: tabs, navigation, input routing, the browser side of the renderer and
//! network contracts, and compositing (design §5).

use std::collections::BTreeMap;
use std::path::PathBuf;

use resincore_gfx::Canvas;
use resincore_ipc::codec::{BoundedString, BoundedVec};
use resincore_ipc::net::{Credentials, Destination, FromNet, NetError, NetMethod, ToNet};
use resincore_ipc::renderer::{
    Bytes, FromRenderer, MAX_TILES, ResourceError, ResponseMeta, SandboxReport, TileUpdate,
    ToRenderer,
};
use resincore_ipc::types::{
    BodyId, BuildId, CursorKind, Disposition, EditCommand, InputEvent, IpcPoint, IpcRect, Key,
    Lifecycle, Modifiers, MouseButton, NamedKey, NavId, NavMethod, RendererId, ReqId, ResourceKind,
    ShmId, TileId,
};
use resincore_net::download::{DownloadFile, parse_content_disposition, suggested_filename};
use resincore_render::PxRect;
use resincore_render::host::TILE_SIDE;
use resincore_store::downloads::{DownloadRecord, DownloadState};
use resincore_store::session::{MAX_ENTRIES_PER_TAB, SessionEntry, SessionStub, TabSnapshot};
use resincore_url::Url;
use resincore_url::csp::{Directive, PolicySet};

use crate::address::{AddressBar, EditKey, Typed, classify_with};
use crate::chrome::{
    self, BAR_H, BarAction, BarItem, BarView, CHROME_H, CaptionRegions, CaptionStyle, ChromeView,
    Fonts, Hit, Layout, LineStyle, PageAction, PageLine, PageView, TabView, Theme, WindowButton,
};
use crate::event::{
    Command, DamageRect, ImeEvent, Monotonic, ShellEffect, ShellEvent, Size, SystemRequest, TabId,
    UiInput, UpdateStatus, WindowOp, WindowState,
};
use crate::history::SessionHistory;
use crate::lifecycle::{FREEZE_AFTER_MS, MAX_COOKIE_SITES, MemoryPolicy, MemoryReport, Pressure};
use crate::memory::{SharedMemory, TilePools};
pub(crate) use crate::profile::Profile;
use crate::profile::Visited;
use crate::search::{self, SearchChoice};

mod sandbox;
mod script;

/// Most tabs open at once.
pub const MAX_TABS: usize = 500;
/// Most subresource requests one renderer may have outstanding (design §4.1 quota).
pub const MAX_RESOURCES_PER_RENDERER: usize = 256;
/// Largest subresource body delivered to a renderer.
pub const MAX_RESOURCE_BYTES: usize = 16 << 20;
/// Largest window side.
pub const MAX_WINDOW_SIDE: u32 = resincore_gfx::MAX_CANVAS_SIDE;
/// Most unanswered copy requests counted per renderer.
const MAX_COPIES_PENDING: u32 = 64;
/// Most abandoned navigations remembered per renderer.
const MAX_STALE_NAVS: usize = 16;
/// A renderer busy with one message this long shows the "not responding" bar (ms; phase-4
/// design §10.4).
pub const HANG_AFTER_MS: u64 = 5_000;
/// A renderer still busy this long after "stop script" is ended (ms).
pub const KILL_AFTER_STOP_MS: u64 = 2_000;
/// How often the shell ticks while a renderer is busy, to watch it (ms).
const HANG_POLL_MS: u64 = 250;
/// Product name in the window title.
pub const PRODUCT: &str = "ResinCore Browser";

/// Most address-bar suggestions shown.
pub const MAX_SUGGESTIONS: usize = 6;
/// Most items listed on a `resincore://` page.
pub const MAX_PAGE_ITEMS: usize = 100;
/// Shortest time between two update checks (ms).
pub const UPDATE_INTERVAL_MS: i64 = 24 * 60 * 60 * 1000;
/// Profile setting holding the wall-clock time (Unix ms) of the last update check.
pub const LAST_UPDATE_CHECK: &str = "update.last_check_ms";
/// Most downloads running at once.
pub const MAX_ACTIVE_DOWNLOADS: usize = 64;
/// Most downloads of this run remembered (finished ones beyond it are forgotten here; the
/// profile keeps its own bounded list).
const MAX_SESSION_DOWNLOADS: usize = 200;
/// Most renderer sandbox reports kept.
const MAX_SANDBOX_REPORTS: usize = 256;
/// The note under the open-as-https question (no search engine is chosen).
const PROMPT_NOT_URL: &str =
    "This is not a web address and no search engine is set (Settings: Ctrl+,).";
/// The note under the open-as-http question of an HTTPS-first failure.
const PROMPT_NO_HTTPS: &str = "This site has no secure connection. Open it without one?";

/// What the browser needs from its surroundings at start (design §5). Clipboard, spawning
/// and the network are effects and events, not calls, so the core never blocks on them.
pub trait Environment {
    /// Build id renderers must answer `Hello` with (design §12.2).
    fn build_id(&self) -> BuildId;
    /// The clock at start.
    fn now(&self) -> Monotonic;
    /// Wall-clock time (Unix ms) at [`Environment::now`], for history, downloads and the
    /// update interval. `None` (the default) reads the system clock whenever it is needed.
    fn wall_clock_ms(&self) -> Option<i64> {
        None
    }
    /// Physical memory of the machine (bytes), for the thresholds and the renderer cap of
    /// design §16.4. `None` (the default): not known, the 8 GB policy with 12 renderers.
    fn physical_memory(&self) -> Option<u64> {
        None
    }
    /// Whether renderers' `SystemFont` requests (platform fallback fonts for characters no
    /// face of the page maps) are answered from the OS font directories. `false` (the
    /// default, and in tests): they fail, so output does not depend on the fonts installed.
    fn system_fonts(&self) -> bool {
        false
    }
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
    /// The system clock at start; from then on the browser advances it only by `Tick`s, so a
    /// test decides how much time passes (stores that expire old records still see a real
    /// date).
    fn wall_clock_ms(&self) -> Option<i64> {
        Some(resincore_store::now_ms())
    }
}

/// What kind of error page a failed navigation shows (design §15).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// The address is not valid or cannot be opened.
    Address,
    /// The network failed (name, connection, timeout, ...): "Try again".
    Network,
    /// The server's certificate is not valid: the page is not loaded.
    Certificate,
    /// A typed host has no working `https://`: the question offers `http://`.
    HttpsFirst,
}

/// A page the browser itself serves at `resincore://<name>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellPage {
    /// `resincore://history`.
    History,
    /// `resincore://bookmarks`.
    Bookmarks,
    /// `resincore://downloads`.
    Downloads,
    /// `resincore://sandbox`: the sandbox level of each process.
    Sandbox,
    /// `resincore://settings`: the search engine.
    Settings,
}

impl ShellPage {
    /// The page for `url`, if it is one.
    pub fn from_url(url: &str) -> Option<ShellPage> {
        const PREFIX: &str = "resincore://";
        let rest = url
            .get(..PREFIX.len())
            .filter(|s| s.eq_ignore_ascii_case(PREFIX))?;
        let name = url[rest.len()..].trim_end_matches('/');
        match name.to_ascii_lowercase().as_str() {
            "history" => Some(ShellPage::History),
            "bookmarks" => Some(ShellPage::Bookmarks),
            "downloads" => Some(ShellPage::Downloads),
            "sandbox" => Some(ShellPage::Sandbox),
            "settings" => Some(ShellPage::Settings),
            _ => None,
        }
    }

    /// Its address.
    pub fn url(self) -> &'static str {
        match self {
            ShellPage::History => "resincore://history",
            ShellPage::Bookmarks => "resincore://bookmarks",
            ShellPage::Downloads => "resincore://downloads",
            ShellPage::Sandbox => "resincore://sandbox",
            ShellPage::Settings => "resincore://settings",
        }
    }

    /// Its title.
    pub fn title(self) -> &'static str {
        match self {
            ShellPage::History => "History",
            ShellPage::Bookmarks => "Bookmarks",
            ShellPage::Downloads => "Downloads",
            ShellPage::Sandbox => "Sandbox",
            ShellPage::Settings => "Settings",
        }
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
        /// Which error page.
        kind: ErrorKind,
    },
    /// The renderer died or was stopped.
    Crashed,
    /// Restored from the session and not loaded yet: no renderer until the tab is activated.
    Discarded,
    /// A `resincore://` page.
    Shell(ShellPage),
}

/// One download, as the download bar and `resincore://downloads` show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadInfo {
    /// Id in the profile's download list (0 if the profile could not store it).
    pub id: u64,
    /// Source URL.
    pub url: String,
    /// File name (sanitized; empty until the response arrived).
    pub name: String,
    /// Where the file is (the final path; the bytes are in `<path>.part` until done).
    pub path: Option<PathBuf>,
    /// State.
    pub state: DownloadState,
    /// Bytes received.
    pub received: u64,
    /// Total size, if known.
    pub total: Option<u64>,
}

#[derive(Debug)]
struct Download {
    /// Key of this run (`NetPurpose::Download`).
    key: u64,
    /// The tab that started it, which is not discarded while it runs (design §16.2).
    tab: Option<TabId>,
    info: DownloadInfo,
    record: DownloadRecord,
    file: Option<DownloadFile>,
    req: Option<ReqId>,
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
    /// The address bar added `https://` to a typed host: a failed secure connection offers
    /// `http://` (HTTPS-first, design §15).
    https_first: bool,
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
    /// Lifecycle of the tab's renderer (design §16.1), as last sent.
    lifecycle: Lifecycle,
    /// When the tab was last shown (made active, or hidden): the oldest is discarded first.
    shown_at: Monotonic,
    /// `sessionStorage` by origin (WP-W3).
    session_storage: BTreeMap<String, script::StorageItems>,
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
            lifecycle: Lifecycle::Background,
            shown_at: Monotonic(0),
            session_storage: BTreeMap::new(),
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
    /// Lifecycle of the tab's renderer (design §16.1); `None` without a renderer.
    pub lifecycle: Option<Lifecycle>,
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
    /// The renderer process group it lives in (design §16.5): its own site, or the group of
    /// the cookie-less site whose process it shares.
    group: String,
    /// The renderer said its page animates (`FromRenderer::Animating`; ADR 0027).
    animating: bool,
    /// A `BeginFrame` was sent and not answered yet: at most one is in flight.
    frame_pending: bool,
    /// When the renderer's next timer is due (`FromRenderer::WakeAfter`; ADR 0028).
    wake_at: Option<Monotonic>,
    /// The Content Security Policy of the document (SEC): checked for every subresource
    /// and `fetch()` it asks for.
    csp: PolicySet,
    /// The renderer's busy count when it was first seen busy, and when (design §10.4).
    busy: Option<(u32, Monotonic)>,
    /// When "stop script" was pressed for the busy count in `busy`.
    stop_at: Option<Monotonic>,
    /// The hang bar was closed for this busy count.
    hang_dismissed: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NetPurpose {
    Document {
        tab: TabId,
    },
    Resource {
        renderer: RendererId,
        req: ReqId,
    },
    /// A download (its index key in `Browser::downloads`).
    Download(u64),
}

#[derive(Debug)]
struct NetRequest {
    purpose: NetPurpose,
    body: Option<BodyId>,
    meta: Option<ResponseMeta>,
    bytes: Vec<u8>,
    too_large: bool,
    /// `FromNet::SiteCookies` of a document, until its response names the site.
    cookies: Option<bool>,
    /// A CORS request (cross-origin web font): the requesting document's origin, which the
    /// response must allow with `Access-Control-Allow-Origin`.
    cors: Option<String>,
    /// The response failed its CORS check: delivered as `Blocked`.
    cors_blocked: bool,
    /// A script's `fetch()` (WP-W3): how its response is checked.
    fetch: Option<Box<script::FetchInfo>>,
    /// The URL a `fetch()` asked for (its response is `redirected` if the final one differs).
    fetch_url: Option<String>,
    /// An opaque response (`no-cors`, cross-origin): its body is not delivered.
    opaque: bool,
    /// `FromNet::DocumentCookies` of a document, until its renderer is told.
    script_cookies: Option<String>,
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
    /// The window's frame (who draws its controls, maximised).
    window: WindowState,
    /// The window button under the pointer.
    caption_hover: Option<WindowButton>,
    /// `Copy`/`Cut` sent to a renderer and not yet answered with `SelectionText`.
    copies_pending: BTreeMap<RendererId, u32>,
    paste_target: Option<Focus>,
    bad_messages: Vec<(RendererId, &'static str)>,
    fonts: Fonts,
    out: Vec<ShellEffect>,
    /// Renderer processes and their tile sections, when renderers run in processes.
    pools: Option<TilePools>,
    /// Wall clock (Unix ms) at `mono_base`, if the environment fixes it.
    wall_base: Option<i64>,
    mono_base: u64,
    /// `composite` ran once.
    frame_shown: bool,
    /// The first frame was shown and an event followed: deferred work may start.
    started: bool,
    /// The restored active tab loads once started.
    restore_pending: bool,
    last_update_check: Option<i64>,
    update: Option<UpdateStatus>,
    update_dismissed: bool,
    /// The "not responding" bar is shown (its state when last drawn).
    hang_shown: Option<bool>,
    downloads: Vec<Download>,
    next_download: u64,
    download_bar: bool,
    /// Bars shown at the bottom of the window, bottom first.
    bars: Vec<BarView>,
    suggestions: Vec<Visited>,
    suggestion: Option<usize>,
    suggest_text: String,
    prompt_note: &'static str,
    /// The search engine for address-bar text that is not a web address.
    search: SearchChoice,
    /// The address bar takes a custom search engine (from `resincore://settings`), not an
    /// address.
    custom_entry: bool,
    /// Why the last custom search engine typed was refused.
    custom_error: Option<&'static str>,
    /// Sandbox level each renderer site reported.
    sandbox: BTreeMap<String, SandboxReport>,
    /// Sandbox level the network process reported (`None` until it does, and again after it
    /// restarts).
    net_sandbox: Option<SandboxReport>,
    /// The browser page shown in the content area (`None`: the renderer's tiles).
    page: Option<PageView>,
    page_dirty: bool,
    page_channels: usize,
    /// The tab and content `page` was built for.
    page_for: Option<(TabId, TabContent)>,
    session_dirty: bool,
    /// The session journal was read (after the first frame, or by the first event that could
    /// change the tabs); before that the tabs are the session stub's.
    session_loaded: bool,
    /// The session stub as last written (or as the profile had it).
    stub_written: Option<SessionStub>,
    journaled: BTreeMap<u64, TabSnapshot>,
    journaled_selected: Option<u64>,
    star: Option<bool>,
    star_url: String,
    star_dirty: bool,
    /// Thresholds and renderer cap (design §16.4).
    policy: MemoryPolicy,
    /// The last memory report.
    memory: Option<MemoryReport>,
    /// Whether each site seen has cookies (design §16.5); bounded by `MAX_COOKIE_SITES`.
    cookie_sites: BTreeMap<String, bool>,
    /// `localStorage` of every origin (WP-W3).
    local_storage: script::LocalStorage,
    /// Tabs discarded for memory or the renderer cap.
    discards: u64,
    /// Renderer processes started past the cap (a site with cookies, nothing to discard).
    over_cap: u64,
    /// Answer `SystemFont` requests ([`Environment::system_fonts`]).
    system_fonts: bool,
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
/// domain` (`resincore_url::site`), or `scheme:` for URLs without one (all `file:` pages are one
/// site).
fn renderer_site(url: &str) -> String {
    match Url::parse(url) {
        Ok(u) => match resincore_url::site(&u) {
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
    match value.and_then(resincore_net::mime::parse_content_type) {
        Some(ct) => (ct.essence, ct.charset),
        None => (String::new(), None),
    }
}

fn header<'h>(
    headers: &'h [(BoundedString<256>, BoundedString<8192>)],
    name: &str,
) -> Option<&'h str> {
    headers
        .iter()
        .find(|(k, _)| k.as_str().eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

/// The CORS check of a response without credentials (Fetch §4.9): a response from the
/// requesting `origin` itself passes; otherwise `Access-Control-Allow-Origin` must be `*` or
/// that origin.
fn cors_allows(origin: &str, final_url: &str, allow: Option<&str>) -> bool {
    if origin_of(final_url).as_str() == origin {
        return true;
    }
    match allow.map(str::trim) {
        Some("*") => true,
        Some(a) => a == origin,
        None => false,
    }
}

/// Whether the renderer shows a document of MIME type `mime` (empty: it sniffs). Images it
/// decodes are shown as an image document (`resincore_render::media`).
fn renderable(mime: &str) -> bool {
    mime.is_empty()
        || resincore_render::media::is_image_document(mime)
        || mime.eq_ignore_ascii_case("text/html")
        || mime.eq_ignore_ascii_case("application/xhtml+xml")
        || mime
            .get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case("text/"))
}

/// `s` cut to at most `max` bytes at a character boundary.
fn clip(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

/// Addresses recorded in the history and offered for bookmarks.
fn is_web(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https" | "file"))
}

fn sandbox_text(r: Option<&SandboxReport>, in_process: bool) -> String {
    match r {
        Some(SandboxReport::Full) => "full".into(),
        Some(SandboxReport::Reduced(why)) => format!("reduced ({})", why.as_str()),
        Some(SandboxReport::None) => "none".into(),
        None if in_process => "none (runs inside the browser process)".into(),
        None => "not reported".into(),
    }
}

fn download_line(d: &DownloadInfo) -> String {
    let name = if d.name.is_empty() {
        "(no name)"
    } else {
        d.name.as_str()
    };
    format!("{name}  -  {}  -  {}", download_state_text(d), d.url)
}

fn download_state_text(d: &DownloadInfo) -> String {
    match d.state {
        DownloadState::InProgress => match d.total.filter(|t| *t > 0) {
            Some(t) => format!("{}%", d.received.min(t).saturating_mul(100) / t),
            None => format!("{} bytes", d.received),
        },
        DownloadState::Complete => "done".into(),
        DownloadState::Failed => "failed".into(),
        DownloadState::Cancelled => "cancelled".into(),
        DownloadState::Interrupted => "interrupted".into(),
    }
}

impl Browser {
    /// A browser for a 1280 × 800 window: the tabs of the profile's session journal, the
    /// selected one active (it loads after the first frame, the others when activated), or
    /// one new tab.
    pub fn new(profile: Profile, env: &dyn Environment) -> Browser {
        let last_update_check = profile.setting_int(LAST_UPDATE_CHECK);
        let search = SearchChoice::load(&profile);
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
            window: WindowState::default(),
            caption_hover: None,
            copies_pending: BTreeMap::new(),
            paste_target: None,
            bad_messages: Vec::new(),
            fonts: Fonts::new(),
            out: Vec::new(),
            pools: None,
            wall_base: env.wall_clock_ms(),
            mono_base: env.now().0,
            frame_shown: false,
            started: false,
            restore_pending: false,
            last_update_check,
            update: None,
            update_dismissed: false,
            hang_shown: None,
            downloads: Vec::new(),
            next_download: 1,
            download_bar: false,
            bars: Vec::new(),
            suggestions: Vec::new(),
            suggestion: None,
            suggest_text: String::new(),
            prompt_note: PROMPT_NOT_URL,
            search,
            custom_entry: false,
            custom_error: None,
            sandbox: BTreeMap::new(),
            net_sandbox: None,
            page: None,
            page_dirty: true,
            page_channels: 0,
            page_for: None,
            session_dirty: false,
            session_loaded: false,
            stub_written: None,
            journaled: BTreeMap::new(),
            journaled_selected: None,
            star: None,
            star_url: String::new(),
            star_dirty: true,
            policy: MemoryPolicy::for_ram(env.physical_memory()),
            memory: None,
            cookie_sites: BTreeMap::new(),
            local_storage: script::LocalStorage::default(),
            discards: 0,
            over_cap: 0,
            system_fonts: env.system_fonts(),
        };
        b.restore_stub();
        b.refresh_page();
        b.out.clear();
        b
    }

    /// Before the first frame (design §10): one tab with the selected tab of the session stub
    /// (≤ 4 KiB: its address and title, not loaded), or one new tab. The rest of the session
    /// comes back with the journal ([`Browser::load_session`]).
    fn restore_stub(&mut self) {
        let stub = self.profile.session_stub().cloned();
        self.open_tab(None, true);
        let Some(stub) = stub else {
            return;
        };
        if stub.tab_count > 0 && !stub.selected_url.is_empty() {
            let t = &mut self.tabs[0];
            t.history.push(&stub.selected_url, &stub.selected_title);
            t.history.go_to(0, &stub.selected_url, &stub.selected_title);
            t.url = stub.selected_url.clone();
            t.title = stub.selected_title.clone();
            t.content = TabContent::Discarded;
            self.activate_restored(0);
            self.set_title();
        }
        self.stub_written = Some(stub);
    }

    /// Whether `ev` may be handled with the tabs of the session stub: before the first frame,
    /// only events that change nothing the journal would hold.
    fn stub_suffices(&self, ev: &ShellEvent) -> bool {
        !self.frame_shown
            && matches!(
                ev,
                ShellEvent::Resize(_)
                    | ShellEvent::Tick(_)
                    | ShellEvent::WindowState(_)
                    | ShellEvent::CaptionHover(_)
                    | ShellEvent::PointerLeft
                    | ShellEvent::Input(
                        UiInput::PointerMove { .. }
                            | UiInput::KeyUp { .. }
                            | UiInput::FocusIn
                            | UiInput::FocusOut
                    )
            )
    }

    /// Read the session journal and bring back its tabs in place of the stub's (once). An
    /// empty or unreadable journal keeps the tabs there are; they are journaled from now on.
    fn load_session(&mut self) {
        self.session_loaded = true;
        if !self.profile.load_session() {
            return;
        }
        if self.restore_session() {
            self.star_dirty = true;
            self.set_title();
            self.redraw_all();
        } else {
            self.session_dirty = true;
        }
    }

    /// Bring back the tabs of the session journal (design §10). Returns whether any came back.
    fn restore_session(&mut self) -> bool {
        let (snapshots, selected) = self.profile.session();
        for s in &snapshots {
            self.journaled.insert(s.id, s.clone());
        }
        self.journaled_selected = selected;
        let mut used: Vec<u32> = Vec::new();
        let mut restored: Vec<(Tab, u64)> = Vec::new();
        for s in snapshots.iter().take(MAX_TABS) {
            let id = u32::try_from(s.id)
                .ok()
                .filter(|i| *i != 0 && !used.contains(i));
            let id = match id {
                Some(i) => i,
                None => {
                    // Not a browser tab id: a new one (the journal is reconciled later).
                    let mut i = 1u32;
                    while used.contains(&i) || snapshots.iter().any(|o| o.id == u64::from(i)) {
                        i = i.saturating_add(1);
                    }
                    i
                }
            };
            used.push(id);
            let mut tab = Tab::new(TabId(id));
            tab.pinned = s.pinned;
            for e in &s.entries {
                tab.history.push(&e.url, &e.title);
            }
            let i = s.current.min(s.entries.len().saturating_sub(1));
            if let Some(cur) = s.entries.get(i) {
                tab.history.go_to(i, &cur.url, &cur.title);
                tab.url = cur.url.clone();
                tab.title = cur.title.clone();
                tab.content = TabContent::Discarded;
            }
            restored.push((tab, s.id));
        }
        if restored.is_empty() {
            return false;
        }
        // Pinned tabs stay before the others.
        restored.sort_by_key(|(t, _)| !t.pinned);
        let active = restored
            .iter()
            .position(|(_, old)| Some(*old) == selected)
            .unwrap_or(0);
        self.next_tab = used
            .iter()
            .max()
            .copied()
            .unwrap_or(0)
            .wrapping_add(1)
            .max(1);
        self.tabs = restored.into_iter().map(|(t, _)| t).collect();
        self.active = usize::MAX;
        self.activate_restored(active);
        self.session_dirty = true;
        true
    }

    /// Make restored tab `ti` active without loading it (it loads once started).
    fn activate_restored(&mut self, ti: usize) {
        self.active = ti.min(self.tabs.len().saturating_sub(1));
        let t = &self.tabs[self.active];
        self.address.set(&t.url);
        if t.content == TabContent::NewTab {
            self.address.focus_all();
            self.focus = Focus::Address;
        } else {
            self.focus = Focus::Content;
            self.restore_pending = true;
        }
    }

    /// Handle one event; returns what the outside world must do, in order.
    pub fn handle(&mut self, ev: ShellEvent) -> Vec<ShellEffect> {
        if !self.session_loaded && !self.stub_suffices(&ev) {
            self.load_session();
        }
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
            ShellEvent::Memory(report) => self.on_memory(report),
            ShellEvent::WindowState(w) => {
                if self.window != w {
                    if self.window.theme != w.theme {
                        // The OS colour scheme changed: every page matches
                        // `prefers-color-scheme` again.
                        let dark = w.theme == Theme::Dark;
                        let ids: Vec<RendererId> = self.channels.keys().copied().collect();
                        for id in ids {
                            self.send_renderer(id, ToRenderer::ColorScheme { dark });
                        }
                    }
                    self.window = w;
                    self.caption_hover = None;
                    self.redraw_all();
                }
            }
            ShellEvent::CaptionHover(h) => self.set_caption_hover(h),
            ShellEvent::PointerLeft => self.set_caption_hover(None),
        }
        self.after_event();
        std::mem::take(&mut self.out)
    }

    // ---- Accessors -------------------------------------------------------------------

    /// The profile.
    pub fn profile(&self) -> &Profile {
        &self.profile
    }

    /// The profile, mutably (to read its stores; changes go through events).
    pub fn profile_mut(&mut self) -> &mut Profile {
        &mut self.profile
    }

    /// The search engine chosen for address-bar text that is not a web address.
    pub fn search_choice(&self) -> &SearchChoice {
        &self.search
    }

    /// Choose the search engine (kept in the profile).
    pub fn set_search_choice(&mut self, choice: SearchChoice) {
        choice.save(&mut self.profile);
        self.search = choice;
        self.page_dirty = true;
        self.refresh_page();
    }

    /// The browser page in the content area (`None` while the renderer's page shows).
    pub fn page(&self) -> Option<&PageView> {
        self.page.as_ref()
    }

    /// Window rectangle of the first clickable line of the browser page whose text contains
    /// `text` (else of the first such line).
    pub fn page_line_rect(&self, text: &str) -> Option<PxRect> {
        let page = self.page.as_ref()?;
        let rects = chrome::page_rects(&self.fonts, self.content_rect(), page);
        let lines: Vec<(&PageLine, PxRect)> = page
            .lines
            .iter()
            .zip(rects)
            .filter(|(l, _)| l.text.contains(text))
            .collect();
        lines
            .iter()
            .find(|(l, _)| l.action.is_some())
            .or(lines.first())
            .map(|(_, r)| *r)
    }

    /// The bars at the bottom of the window, bottom first.
    pub fn bars(&self) -> &[BarView] {
        &self.bars
    }

    /// Window rectangle of the first clickable bar item whose text contains `text` (else of
    /// the first such item).
    pub fn bar_item_rect(&self, text: &str) -> Option<PxRect> {
        let mut items: Vec<(bool, PxRect)> = Vec::new();
        for (i, bar) in self.bars.iter().enumerate() {
            let rects = chrome::bar_rects(&self.fonts, self.bar_rect(i), bar);
            for (it, r) in bar.items.iter().zip(rects) {
                if it.text.contains(text) {
                    items.push((it.action.is_some(), r));
                }
            }
        }
        items
            .iter()
            .find(|(clickable, _)| *clickable)
            .or(items.first())
            .map(|(_, r)| *r)
    }

    /// Downloads of this run, oldest first.
    pub fn downloads(&self) -> Vec<DownloadInfo> {
        self.downloads.iter().map(|d| d.info.clone()).collect()
    }

    /// What the updater last reported.
    pub fn update_status(&self) -> Option<&UpdateStatus> {
        self.update.as_ref()
    }

    /// Address-bar suggestions shown (title, URL).
    pub fn suggestions(&self) -> Vec<(String, String)> {
        self.suggestions
            .iter()
            .map(|v| (v.title.clone(), v.url.clone()))
            .collect()
    }

    /// The selected suggestion.
    pub fn suggestion_selected(&self) -> Option<usize> {
        self.suggestion
    }

    /// The bookmark star: `Some(bookmarked)` when shown.
    pub fn bookmark_star(&self) -> Option<bool> {
        self.star
    }

    /// The sandbox level each renderer site reported.
    pub fn sandbox_reports(&self) -> &BTreeMap<String, SandboxReport> {
        &self.sandbox
    }

    /// The sandbox level the network process reported, if it has since it last started.
    pub fn net_sandbox_report(&self) -> Option<&SandboxReport> {
        self.net_sandbox.as_ref()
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
                lifecycle: t.renderer.map(|_| t.lifecycle),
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
            let (b, _, _) =
                Layout::with_caption(self.size.width, &pinned, self.window.caption).prompt();
            r.height = r.height.max((b.y + b.height as i32).max(0) as u32);
        }
        if !self.suggestions.is_empty() {
            r.height = r
                .height
                .max(self.suggestions_bottom(self.suggestions.len()));
        }
        self.out.push(ShellEffect::Redraw(r));
    }

    /// Bottom edge (px) of a list of `n` suggestions.
    fn suggestions_bottom(&self, n: usize) -> u32 {
        let (layout, _) = self.layout();
        layout
            .suggestion_rows(n)
            .last()
            .map_or(CHROME_H, |r| (r.y + r.height as i32).max(0) as u32)
    }

    /// Whether the suggestion list is drawn.
    fn suggestions_shown(&self) -> bool {
        self.prompt.is_none() && self.address.focused && !self.suggestions.is_empty()
    }

    /// Rectangle of bar `i` (0 = the bottom one).
    fn bar_rect(&self, i: usize) -> PxRect {
        let up = (i as u32).saturating_add(1).saturating_mul(BAR_H);
        let y = self.size.height.saturating_sub(up).max(CHROME_H);
        PxRect::new(0, y as i32, self.size.width, BAR_H)
    }

    /// The wall clock (Unix ms).
    fn wall_ms(&self) -> i64 {
        match self.wall_base {
            Some(base) => {
                let since = i64::try_from(self.now.0.saturating_sub(self.mono_base)).unwrap_or(0);
                base.saturating_add(since)
            }
            None => resincore_store::now_ms(),
        }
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
        pools.set_process_cap(self.policy.renderer_cap);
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
        let tab_id = self.tabs.get(ti)?.id;
        let group = self.place(ti, site);
        let id = RendererId(self.next_renderer);
        self.next_renderer = self.next_renderer.wrapping_add(1).max(1);
        let memory = match &self.pools {
            None => SharedMemory::new(),
            Some(p) => p.attach(id, &group).ok()?,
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
                group,
                animating: false,
                frame_pending: false,
                wake_at: None,
                csp: PolicySet::default(),
                busy: None,
                stop_at: None,
                hang_dismissed: None,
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
        if self.window.theme == Theme::Dark {
            // Renderers start light (`prefers-color-scheme`).
            self.send_renderer(id, ToRenderer::ColorScheme { dark: true });
        }
        if let Some(t) = self.tabs.get_mut(ti) {
            t.renderer = Some(id);
            t.tiles.clear();
            t.lifecycle = lifecycle;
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
        // The new process reports its own level.
        if self.net_sandbox.take().is_some() {
            self.page_dirty = true;
        }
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
        self.crash_renderer(id);
    }

    /// End renderer `id` and show the crash page in its tab.
    fn crash_renderer(&mut self, id: RendererId) {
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
            FromRenderer::Animating(on) => {
                if let Some(c) = self.channels.get_mut(&id) {
                    c.animating = on;
                    c.frame_pending = false;
                }
            }
            FromRenderer::WakeAfter(ms) => {
                let now = self.now;
                if let Some(c) = self.channels.get_mut(&id) {
                    c.wake_at = ms.map(|ms| Monotonic(now.0.saturating_add(u64::from(ms))));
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
                if is_web(u.as_str()) {
                    let t = Some(title.as_str()).filter(|t| !t.is_empty());
                    let now = self.wall_ms();
                    self.profile.record_visit(u.as_str(), t, now);
                    self.mark_history_changed();
                }
            }
            FromRenderer::TitleChanged(t) => {
                let tab = &mut self.tabs[ti];
                tab.title = t.into_string();
                let title = tab.title.clone();
                tab.history.replace_current(None, &title);
                if tab.content == TabContent::Page && is_web(&tab.url) {
                    let url = tab.url.clone();
                    self.profile.set_history_title(&url, &title);
                    self.mark_history_changed();
                }
                self.session_dirty = true;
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
                    Disposition::Download => {
                        let doc = self.channels.get(&id).map_or("", |c| c.doc_url.as_str());
                        let site = origin_of(doc);
                        self.start_download(&target, method, body, site, Some(tab_id));
                    }
                }
            }
            FromRenderer::RequestResource { req, url, kind } => {
                self.request_resource(id, req, url.as_str(), kind)
            }
            FromRenderer::Fetch {
                req,
                url,
                method,
                headers,
                body,
                mode,
                credentials,
            } => self.script_fetch(
                id,
                script::ScriptFetch {
                    req,
                    url: url.into_string(),
                    method,
                    headers: headers.into_vec(),
                    body,
                    mode,
                    credentials,
                },
            ),
            FromRenderer::AbortFetch(req) => self.abort_script_fetch(id, req),
            FromRenderer::SetCookie(value) => self.script_set_cookie(id, value.as_str()),
            FromRenderer::StorageChanged { session, edit } => {
                self.script_storage(id, ti, session, &edit)
            }
            FromRenderer::UrlChanged { url, replace } => {
                self.script_url_changed(id, ti, url.as_str(), replace)
            }
            FromRenderer::HistoryGo(delta) => {
                let current = self.tabs[ti].renderer == Some(id) && self.tabs[ti].loading.is_none();
                if current && delta != 0 {
                    self.go_history(ti, i64::from(delta));
                } else if current {
                    self.reload(ti);
                }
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
                        let len = len.min(resincore_ipc::renderer::MAX_SELECTION as u32);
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
            FromRenderer::SandboxStatus(level) => {
                let Some(site) = self.channels.get(&id).map(|c| c.site.clone()) else {
                    return;
                };
                if !self.sandbox.contains_key(&site) && self.sandbox.len() >= MAX_SANDBOX_REPORTS {
                    let live: Vec<String> =
                        self.channels.values().map(|c| c.site.clone()).collect();
                    self.sandbox.retain(|s, _| live.contains(s));
                    if self.sandbox.len() >= MAX_SANDBOX_REPORTS {
                        return;
                    }
                }
                self.sandbox.insert(site, level);
                self.page_dirty = true;
            }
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

    /// Answer renderers' `SystemFont` requests from the OS font directories from now on (an
    /// embedder whose [`Environment`] is a test one, such as `render --scripts`, still draws
    /// with the installed fonts, as the window does).
    pub fn set_system_fonts(&mut self, on: bool) {
        self.system_fonts = on;
    }

    /// Whether `SystemFont` requests are answered ([`Browser::set_system_fonts`]).
    pub fn system_fonts(&self) -> bool {
        self.system_fonts
    }

    /// A `SystemFont` request: a subset of an OS font with the characters `url` names
    /// (`resincore_text::font::fallback`), read here because renderers cannot open files.
    fn system_font(&mut self, id: RendererId, req: ReqId, url: &str) {
        let found = self
            .system_fonts
            .then(|| resincore_text::font::fallback::parse_request(url))
            .flatten()
            .and_then(|(class, chars)| {
                resincore_text::font::fallback::load_fallback(class, &chars)
            });
        let msg = found
            .and_then(|data| {
                let bytes = if data.len() <= resincore_ipc::MAX_INLINE_BYTES {
                    BoundedVec::new(data).map(Bytes::Inline)
                } else {
                    let len = u32::try_from(data.len()).ok()?;
                    self.channels
                        .get(&id)?
                        .memory
                        .put_blob(&data)
                        .map(|shm| Bytes::Shared { shm, len })
                };
                let meta = ResponseMeta {
                    status: 200,
                    url: BoundedString::truncated(url),
                    mime: BoundedString::truncated("font/ttf"),
                    charset: None,
                };
                bytes.map(|bytes| ToRenderer::ResourceData { req, meta, bytes })
            })
            .unwrap_or(ToRenderer::ResourceFailed {
                req,
                error: ResourceError::Blocked,
            });
        self.send_renderer(id, msg);
    }

    fn request_resource(&mut self, id: RendererId, req: ReqId, url: &str, kind: ResourceKind) {
        if kind == ResourceKind::SystemFont {
            return self.system_font(id, req, url);
        }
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
        let directive = match kind {
            ResourceKind::Stylesheet => Directive::StyleSrc,
            ResourceKind::Image => Directive::ImgSrc,
            ResourceKind::Font => Directive::FontSrc,
            ResourceKind::Script | ResourceKind::ModuleScript => Directive::ScriptSrc,
            ResourceKind::SystemFont => Directive::FontSrc,
        };
        let target = self
            .allowed_url(id, url, false)
            .filter(|t| self.csp_allows(id, directive, t));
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
            ResourceKind::Script | ResourceKind::ModuleScript => Destination::Script,
            ResourceKind::SystemFont => Destination::Font,
        };
        let mut headers = BoundedVec::default();
        let mut credentials = Credentials::Include;
        if matches!(kind, ResourceKind::Font | ResourceKind::ModuleScript) {
            // Web fonts (CSS Fonts 4 §4.8.2) and module scripts (HTML "fetch a single module
            // script": `cors` mode, `same-origin` credentials) are CORS requests: cookies only
            // same-origin, and a cross-origin response must allow the document's origin.
            credentials = Credentials::SameOrigin;
            let target_origin = origin_of(&target);
            if target_origin.as_str() != site.as_str() {
                let _ = headers.push((
                    BoundedString::truncated("origin"),
                    BoundedString::truncated(site.as_str()),
                ));
                if let Some(r) = self.net.get_mut(&net_req) {
                    r.cors = Some(site.as_str().to_owned());
                }
            }
        }
        self.out.push(ShellEffect::ToNet(ToNet::Fetch {
            req: net_req,
            url: BoundedString::truncated(&target),
            method: NetMethod::Get,
            headers,
            body: None,
            destination,
            top_level_site: site.clone(),
            initiator_site: Some(site),
            credentials,
        }));
    }

    /// Whether the Content Security Policy of renderer `id`'s document allows a load of
    /// `url` governed by `directive` (SEC).
    pub(super) fn csp_allows(&self, id: RendererId, directive: Directive, url: &str) -> bool {
        let Some(c) = self.channels.get(&id) else {
            return false;
        };
        if c.csp.is_empty() {
            return true;
        }
        match (Url::parse(url), Url::parse(&c.doc_url)) {
            (Ok(u), Ok(d)) => c.csp.allows_url(directive, &u, &d, false),
            _ => false,
        }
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
                cookies: None,
                cors: None,
                cors_blocked: false,
                fetch: None,
                fetch_url: None,
                opaque: false,
                script_cookies: None,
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
                let r_cookies = r.cookies;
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
                        if let (Some(u), Some(c)) = (&final_url, r_cookies) {
                            self.note_cookies(&renderer_site(u), c);
                        }
                        let Some(ti) = self.tab_index(tab) else {
                            return self.drop_net_request(req, true);
                        };
                        if final_url.is_none() {
                            self.drop_net_request(req, true);
                            return self.fail_navigation(ti, "The server sent an invalid address.");
                        }
                        let disposition = header(headers.as_slice(), "content-disposition");
                        let attachment = disposition
                            .and_then(parse_content_disposition)
                            .is_some_and(|d| d.attachment);
                        if (200..300).contains(&status) && (attachment || !renderable(&mime)) {
                            return self.document_to_download(ti, req, &meta, disposition);
                        }
                        let csp: Vec<&str> = headers
                            .as_slice()
                            .iter()
                            .filter(|(k, _)| {
                                k.as_str().eq_ignore_ascii_case("content-security-policy")
                            })
                            .map(|(_, v)| v.as_str())
                            .collect();
                        let csp = csp.join(",");
                        self.start_document(ti, req, meta, csp);
                    }
                    NetPurpose::Resource { .. } => {
                        let mut fetch = false;
                        if let Some(r) = self.net.get_mut(&req) {
                            if let Some(origin) = r.cors.as_deref() {
                                r.cors_blocked = !cors_allows(
                                    origin,
                                    final_url.as_deref().unwrap_or(""),
                                    header(headers.as_slice(), "access-control-allow-origin"),
                                );
                            }
                            r.meta = Some(meta);
                            fetch = r.fetch.is_some();
                        }
                        if fetch {
                            self.script_fetch_response(
                                req,
                                final_url.as_deref().unwrap_or(""),
                                status,
                                headers.as_slice(),
                            );
                        }
                    }
                    NetPurpose::Download(key) => {
                        let disposition = header(headers.as_slice(), "content-disposition");
                        self.download_response(key, &meta, disposition);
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
                    NetPurpose::Download(key) => self.download_chunk(key, data.as_slice()),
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
                    NetPurpose::Download(key) => self.download_end(key, None),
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
                                self.fail_net(ti, error);
                            }
                        }
                    }
                    NetPurpose::Download(key) => self.download_end(key, Some(error)),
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
            FromNet::DownloadProgress {
                req,
                received,
                total,
            } => {
                let Some(NetPurpose::Download(key)) = self.net.get(&req).map(|r| r.purpose) else {
                    return;
                };
                if let Some(d) = self.downloads.iter_mut().find(|d| d.key == key)
                    && d.info.state == DownloadState::InProgress
                {
                    d.info.received = d.info.received.max(received);
                    d.info.total = total.or(d.info.total);
                    self.page_dirty = true;
                }
            }
            FromNet::SandboxStatus(level) => {
                self.net_sandbox = Some(level);
                self.page_dirty = true;
            }
            FromNet::SiteCookies { req, has_cookies } => {
                if let Some(r) = self.net.get_mut(&req)
                    && matches!(r.purpose, NetPurpose::Document { .. })
                {
                    r.cookies = Some(has_cookies);
                }
            }
            FromNet::DocumentCookies { req, cookies } => {
                if let Some(r) = self.net.get_mut(&req)
                    && matches!(r.purpose, NetPurpose::Document { .. })
                {
                    r.script_cookies = Some(cookies.into_string());
                }
            }
        }
    }

    // ---- Downloads -------------------------------------------------------------------

    fn download_index(&self, key: u64) -> Option<usize> {
        self.downloads.iter().position(|d| d.key == key)
    }

    /// A new download of `url` (not requested yet); `None` if too many are running.
    fn new_download(&mut self, url: &str, tab: Option<TabId>) -> Option<u64> {
        let running = self
            .downloads
            .iter()
            .filter(|d| d.info.state == DownloadState::InProgress)
            .count();
        let key = self.next_download;
        self.next_download = self.next_download.wrapping_add(1).max(1);
        let now = self.wall_ms();
        let record = DownloadRecord {
            id: 0,
            url: clip(url, resincore_store::MAX_URL_BYTES),
            target_path: String::new(),
            mime: String::new(),
            state: DownloadState::InProgress,
            received_bytes: 0,
            total_bytes: None,
            started_ms: now,
            finished_ms: None,
        };
        let mut d = Download {
            key,
            tab,
            info: DownloadInfo {
                id: 0,
                url: url.to_owned(),
                name: String::new(),
                path: None,
                state: DownloadState::InProgress,
                received: 0,
                total: None,
            },
            record,
            file: None,
            req: None,
        };
        d.record.id = self.profile.add_download(&d.record);
        d.info.id = d.record.id;
        if self.downloads.len() >= MAX_SESSION_DOWNLOADS
            && let Some(i) = self
                .downloads
                .iter()
                .position(|d| d.info.state != DownloadState::InProgress)
        {
            self.downloads.remove(i);
        }
        // At most `MAX_ACTIVE_DOWNLOADS` run, so a finished one was removed above.
        let refused = running >= MAX_ACTIVE_DOWNLOADS;
        self.downloads.push(d);
        self.download_bar = true;
        self.page_dirty = true;
        if refused {
            self.finish_download(key, DownloadState::Failed);
            return None;
        }
        Some(key)
    }

    /// A download asked for by a page (`Disposition::Download`).
    fn start_download(
        &mut self,
        url: &str,
        method: NetMethod,
        body: Option<Vec<u8>>,
        site: BoundedString<512>,
        tab: Option<TabId>,
    ) {
        let Some(key) = self.new_download(url, tab) else {
            return;
        };
        let req = self.new_net_request(NetPurpose::Download(key));
        if let Some(i) = self.download_index(key) {
            self.downloads[i].req = Some(req);
        }
        self.out.push(ShellEffect::ToNet(ToNet::Fetch {
            req,
            url: BoundedString::truncated(url),
            method,
            headers: BoundedVec::default(),
            body: body.and_then(BoundedVec::new),
            destination: Destination::Download,
            top_level_site: site.clone(),
            initiator_site: Some(site),
            credentials: Credentials::Include,
        }));
    }

    /// A document response the renderer does not show (an attachment, or a type it cannot
    /// render) becomes a download; the tab stays where it was.
    fn document_to_download(
        &mut self,
        ti: usize,
        req: ReqId,
        meta: &ResponseMeta,
        disposition: Option<&str>,
    ) {
        let current = self.tabs[ti]
            .loading
            .as_ref()
            .is_some_and(|p| p.net_req == req);
        if !current {
            return self.drop_net_request(req, true);
        }
        // The request goes on as the download: only the tab's navigation ends.
        if let Some(p) = self.tabs[ti].loading.as_mut() {
            p.net_req = ReqId(0);
        }
        self.cancel_loading(ti, false);
        if ti == self.active {
            if !self.address.focused {
                let url = self.tabs[ti].url.clone();
                self.address.set(&url);
            }
            self.set_title();
            self.redraw_chrome();
        }
        let tab = self.tabs.get(ti).map(|t| t.id);
        let Some(key) = self.new_download(meta.url.as_str(), tab) else {
            return self.drop_net_request(req, true);
        };
        if let Some(r) = self.net.get_mut(&req) {
            r.purpose = NetPurpose::Download(key);
        }
        if let Some(i) = self.download_index(key) {
            self.downloads[i].req = Some(req);
        }
        self.download_response(key, meta, disposition);
    }

    /// Response headers of a download arrived: open its file.
    fn download_response(&mut self, key: u64, meta: &ResponseMeta, disposition: Option<&str>) {
        let Some(i) = self.download_index(key) else {
            return;
        };
        if self.downloads[i].info.state != DownloadState::InProgress
            || self.downloads[i].file.is_some()
        {
            return;
        }
        if !(200..300).contains(&meta.status) {
            return self.finish_download(key, DownloadState::Failed);
        }
        let Ok(url) = Url::parse(meta.url.as_str()) else {
            return self.finish_download(key, DownloadState::Failed);
        };
        let mime = meta.mime.as_str();
        let name = suggested_filename(disposition, &url, Some(mime).filter(|m| !m.is_empty()));
        let file = self
            .profile
            .downloads_dir()
            .map(PathBuf::from)
            .and_then(|dir| {
                std::fs::create_dir_all(&dir).ok()?;
                DownloadFile::create(&dir, &name).ok()
            });
        let Some(file) = file else {
            self.downloads[i].info.name = name;
            return self.finish_download(key, DownloadState::Failed);
        };
        let path = file.final_path().to_path_buf();
        let d = &mut self.downloads[i];
        d.info.name = path
            .file_name()
            .map_or(name, |n| n.to_string_lossy().into_owned());
        d.info.url = url.as_str().to_owned();
        d.info.path = Some(path.clone());
        d.record.url = clip(url.as_str(), resincore_store::MAX_URL_BYTES);
        d.record.target_path = clip(
            &path.to_string_lossy(),
            resincore_store::downloads::MAX_PATH_BYTES,
        );
        d.record.mime = clip(mime, resincore_store::downloads::MAX_MIME_BYTES);
        d.file = Some(file);
        let rec = d.record.clone();
        self.profile.update_download(&rec);
        self.page_dirty = true;
    }

    fn download_chunk(&mut self, key: u64, bytes: &[u8]) {
        let Some(i) = self.download_index(key) else {
            return;
        };
        let d = &mut self.downloads[i];
        let Some(file) = d.file.as_mut() else {
            return;
        };
        if file.write(bytes).is_err() {
            return self.finish_download(key, DownloadState::Failed);
        }
        d.info.received = d.info.received.max(file.written());
        self.page_dirty = true;
    }

    /// The body ended (`error: None`) or the request failed.
    fn download_end(&mut self, key: u64, error: Option<NetError>) {
        if let Some(i) = self.download_index(key) {
            self.downloads[i].req = None;
        }
        let state = match error {
            None => DownloadState::Complete,
            Some(NetError::Cancelled) => DownloadState::Cancelled,
            Some(_) => DownloadState::Failed,
        };
        self.finish_download(key, state);
    }

    /// End download `key` in `state`: the file is finished (renamed) or removed, the request
    /// cancelled if it still runs, the profile told.
    fn finish_download(&mut self, key: u64, state: DownloadState) {
        let Some(i) = self.download_index(key) else {
            return;
        };
        if self.downloads[i].info.state != DownloadState::InProgress {
            return;
        }
        if let Some(req) = self.downloads[i].req.take() {
            self.drop_net_request(req, true);
        }
        let now = self.wall_ms();
        let d = &mut self.downloads[i];
        let mut state = state;
        match d.file.take() {
            Some(f) if state == DownloadState::Complete => {
                let src = Url::parse(&d.info.url);
                match src
                    .map_err(|_| ())
                    .and_then(|u| f.finish(&u).map_err(|_| ()))
                {
                    Ok(p) => d.info.path = Some(p),
                    Err(()) => state = DownloadState::Failed,
                }
            }
            Some(f) => f.cancel(),
            // Ended before a file was opened.
            None if state == DownloadState::Complete => state = DownloadState::Failed,
            None => {}
        }
        d.info.state = state;
        d.record.state = state;
        d.record.received_bytes = d.info.received;
        d.record.total_bytes = d.info.total;
        d.record.finished_ms = Some(now);
        let rec = d.record.clone();
        self.profile.update_download(&rec);
        self.page_dirty = true;
    }

    fn deliver_resource(&mut self, renderer: RendererId, req: ReqId, r: NetRequest) {
        let Some(c) = self.channels.get_mut(&renderer) else {
            return;
        };
        c.outstanding = c.outstanding.saturating_sub(1);
        if r.cors_blocked {
            let error = ResourceError::Blocked;
            return self.send_renderer(renderer, ToRenderer::ResourceFailed { req, error });
        }
        // An opaque response's body stays in the browser.
        let data = if r.opaque { Vec::new() } else { r.bytes };
        let msg = match (r.meta, r.too_large) {
            (Some(meta), false) => {
                let bytes = if data.len() <= resincore_ipc::MAX_INLINE_BYTES {
                    BoundedVec::new(data).map(Bytes::Inline)
                } else {
                    let len = u32::try_from(data.len()).ok();
                    c.memory
                        .put_blob(&data)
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
    fn start_document(&mut self, ti: usize, req: ReqId, meta: ResponseMeta, csp: String) {
        let current = self.tabs[ti]
            .loading
            .as_ref()
            .is_some_and(|p| p.net_req == req);
        if !current {
            return self.drop_net_request(req, true);
        }
        // One renderer per site (design §13.2): a document of another site gets a new one.
        let site = renderer_site(meta.url.as_str());
        let current = self.tabs[ti].renderer.filter(|r| {
            self.channels.get(r).is_some_and(|c| {
                // A site that has cookies now leaves a shared process (design §16.5).
                c.site == site && (self.cookie_less(&site) || !self.group_is_shared(&c.group))
            })
        });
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
        c.csp = PolicySet::parse([csp.as_str()]);
        if let Some(p) = self.tabs[ti].loading.as_mut() {
            p.nav = Some(nav);
            p.renderer_body = Some(body);
        }
        let url = meta.url.as_str().to_owned();
        self.send_renderer(rid, ToRenderer::Navigate { nav, meta, body });
        if !csp.trim().is_empty() {
            self.send_renderer(
                rid,
                ToRenderer::ContentSecurityPolicy(BoundedString::truncated(&csp)),
            );
        }
        let cookies = self.net.get_mut(&req).and_then(|r| r.script_cookies.take());
        self.send_document_state(rid, ti, &url, cookies);
    }

    // ---- Lifecycle and memory pressure (design §16) ----------------------------------

    /// The thresholds and renderer cap in use.
    pub fn memory_policy(&self) -> MemoryPolicy {
        self.policy
    }

    /// Use `policy` from now on (the embedder, or a test, knows better than the environment).
    pub fn set_memory_policy(&mut self, policy: MemoryPolicy) {
        self.policy = policy;
        if let Some(p) = &self.pools {
            p.set_process_cap(policy.renderer_cap);
        }
    }

    /// The last memory report the runtime sent.
    pub fn memory_report(&self) -> Option<&MemoryReport> {
        self.memory.as_ref()
    }

    /// Tabs discarded so far for memory or the renderer cap.
    pub fn discarded_tabs(&self) -> u64 {
        self.discards
    }

    /// Renderer processes started past the cap so far (a site with cookies, or one not known
    /// yet, when no process could be freed; design §16.5).
    pub fn renderer_cap_exceeded(&self) -> u64 {
        self.over_cap
    }

    /// Renderer process groups in use (the renderer processes, design §16.5).
    pub fn renderer_groups(&self) -> usize {
        self.group_count()
    }

    /// Whether `site` is known to have no cookies (`FromNet::SiteCookies`).
    pub fn site_without_cookies(&self, site: &str) -> bool {
        self.cookie_less(site)
    }

    /// Change tab `ti`'s lifecycle (design §16.1): the renderer is told, and a frozen tab's
    /// tiles go back to it (they are stale by the time the tab shows again).
    fn set_tab_lifecycle(&mut self, ti: usize, state: Lifecycle) {
        let Some(t) = self.tabs.get_mut(ti) else {
            return;
        };
        let Some(rid) = t.renderer else {
            t.lifecycle = state;
            return;
        };
        if t.lifecycle == state {
            return;
        }
        t.lifecycle = state;
        let released: Vec<TileId> = if state == Lifecycle::Frozen {
            std::mem::take(&mut t.tiles).into_values().collect()
        } else {
            Vec::new()
        };
        self.send_renderer(rid, ToRenderer::SetLifecycle(state));
        for part in released.chunks(MAX_TILES) {
            if let Some(v) = BoundedVec::new(part.to_vec()) {
                self.send_renderer(rid, ToRenderer::TilesReleased(v));
            }
        }
    }

    /// Whether background tab `ti` may be frozen now.
    fn freezable(&self, ti: usize) -> bool {
        self.tabs.get(ti).is_some_and(|t| {
            ti != self.active
                && t.renderer.is_some()
                && t.lifecycle == Lifecycle::Background
                && t.loading.is_none()
        })
    }

    /// Freeze the tabs that have been in the background for [`FREEZE_AFTER_MS`].
    fn freeze_idle(&mut self) {
        let now = self.now.0;
        for ti in 0..self.tabs.len() {
            if self.freezable(ti) && now.saturating_sub(self.tabs[ti].shown_at.0) >= FREEZE_AFTER_MS
            {
                self.set_tab_lifecycle(ti, Lifecycle::Frozen);
            }
        }
    }

    /// The runtime measured every process (design §16.4).
    fn on_memory(&mut self, report: MemoryReport) {
        let pressure = self.policy.pressure(report.total());
        self.memory = Some(report);
        if pressure >= Pressure::Moderate {
            for ti in 0..self.tabs.len() {
                if self.freezable(ti) {
                    self.set_tab_lifecycle(ti, Lifecycle::Frozen);
                }
            }
        }
        if pressure == Pressure::Critical {
            // One per report: the next report decides again with the memory given back.
            if let Some(ti) = self.oldest_discardable() {
                self.discard(ti);
            }
        }
    }

    /// Whether tab `ti` may be discarded (design §16.2).
    fn discardable(&self, ti: usize) -> bool {
        let Some(t) = self.tabs.get(ti) else {
            return false;
        };
        ti != self.active
            && !t.pinned
            && t.form_state.is_empty()
            && t.loading.is_none()
            && t.content == TabContent::Page
            && t.renderer.is_some()
            && !self
                .downloads
                .iter()
                .any(|d| d.tab == Some(t.id) && d.info.state == DownloadState::InProgress)
    }

    /// The discardable tab hidden longest.
    fn oldest_discardable(&self) -> Option<usize> {
        (0..self.tabs.len())
            .filter(|&ti| self.discardable(ti))
            .min_by_key(|&ti| self.tabs[ti].shown_at)
    }

    /// Discard tab `ti` (design §16.1): its renderer channel closes (the process ends with its
    /// last channel); its address, title and session history stay, and it loads again when
    /// shown.
    fn discard(&mut self, ti: usize) {
        let Some(rid) = self.tabs.get(ti).and_then(|t| t.renderer) else {
            return;
        };
        self.close_renderer(rid);
        let t = &mut self.tabs[ti];
        t.content = TabContent::Discarded;
        t.scroll = (0, 0);
        t.content_size = (0, 0);
        t.find = (0, 0);
        t.lifecycle = Lifecycle::Background;
        self.discards = self.discards.saturating_add(1);
    }

    /// Note whether `site` has cookies; once it has, it keeps that mark.
    fn note_cookies(&mut self, site: &str, has: bool) {
        let full = self.cookie_sites.len() >= MAX_COOKIE_SITES;
        match self.cookie_sites.get_mut(site) {
            Some(v) => *v |= has,
            // Beyond the table the site counts as having cookies (never shared).
            None if full => {}
            None => {
                self.cookie_sites.insert(site.to_owned(), has);
            }
        }
    }

    fn cookie_less(&self, site: &str) -> bool {
        self.cookie_sites.get(site) == Some(&false)
    }

    fn group_count(&self) -> usize {
        let mut groups: Vec<&str> = self.channels.values().map(|c| c.group.as_str()).collect();
        groups.sort_unstable();
        groups.dedup();
        groups.len()
    }

    /// Whether process group `group` holds more than one site.
    fn group_is_shared(&self, group: &str) -> bool {
        let mut sites = self
            .channels
            .values()
            .filter(|c| c.group == group)
            .map(|c| c.site.as_str());
        let first = sites.next();
        sites.any(|s| Some(s) != first)
    }

    /// The group a new channel of `site` joins without starting a process: one already
    /// showing the site — unless the site has (or may have) cookies and the group is shared.
    fn joinable_group(&self, site: &str) -> Option<String> {
        self.channels
            .values()
            .filter(|c| c.site == site)
            .map(|c| c.group.as_str())
            .find(|g| self.cookie_less(site) || !self.group_is_shared(g))
            .map(str::to_owned)
    }

    /// A group name for a new process of `site`, unused by any channel.
    fn fresh_group(&self, site: &str) -> String {
        let used = |g: &str| self.channels.values().any(|c| c.group == g);
        if !used(site) {
            return site.to_owned();
        }
        for n in 2..=self.channels.len().saturating_add(2) {
            let g = format!("{site}#{n}");
            if !used(&g) {
                return g;
            }
        }
        format!("{site}#{}", self.next_renderer)
    }

    /// The process group a new channel of tab `ti` showing `site` goes to (design §16.5):
    /// the site's own; at the cap, first the oldest group whose tabs may all be discarded is
    /// discarded, then a site without cookies shares the smallest group of sites without
    /// cookies; otherwise the cap is exceeded (a site with cookies is never shared).
    fn place(&mut self, ti: usize, site: &str) -> String {
        if let Some(g) = self.joinable_group(site) {
            return g;
        }
        if self.group_count() < self.policy.renderer_cap || self.discard_oldest_group(ti) {
            return self.fresh_group(site);
        }
        if self.cookie_less(site) {
            if let Some(g) = self.shareable_group() {
                return g;
            }
        }
        self.over_cap = self.over_cap.saturating_add(1);
        self.fresh_group(site)
    }

    /// Discard every tab of the group whose most recently shown tab is the oldest, among the
    /// groups whose tabs (other than `except`) may all be discarded. Returns whether one was.
    fn discard_oldest_group(&mut self, except: usize) -> bool {
        // group -> (all discardable, newest shown, tabs)
        let mut groups: BTreeMap<&str, (bool, Monotonic, Vec<usize>)> = BTreeMap::new();
        for (ti, t) in self.tabs.iter().enumerate() {
            if ti == except {
                continue;
            }
            let Some(c) = t.renderer.and_then(|r| self.channels.get(&r)) else {
                continue;
            };
            let e = groups
                .entry(c.group.as_str())
                .or_insert((true, Monotonic(0), Vec::new()));
            e.0 &= self.discardable(ti);
            e.1 = e.1.max(t.shown_at);
            e.2.push(ti);
        }
        // A group with a channel of no tab (closing) or of `except` is not freed by this.
        let busy = |g: &str| {
            self.channels.iter().any(|(r, c)| {
                c.group == g
                    && !self
                        .tabs
                        .iter()
                        .enumerate()
                        .any(|(ti, t)| ti != except && t.renderer == Some(*r))
            })
        };
        let victim = groups
            .iter()
            .filter(|(g, (all, _, _))| *all && !busy(g))
            .min_by_key(|(_, (_, newest, _))| *newest)
            .map(|(_, (_, _, tabs))| tabs.clone());
        let Some(tabs) = victim else {
            return false;
        };
        for ti in tabs {
            self.discard(ti);
        }
        true
    }

    /// The group with the fewest channels among those whose sites all have no cookies.
    fn shareable_group(&self) -> Option<String> {
        let mut groups: BTreeMap<&str, (bool, usize)> = BTreeMap::new();
        for c in self.channels.values() {
            let e = groups.entry(c.group.as_str()).or_insert((true, 0));
            e.0 &= self.cookie_less(&c.site);
            e.1 += 1;
        }
        groups
            .into_iter()
            .filter(|(_, (ok, _))| *ok)
            .min_by_key(|(_, (_, n))| *n)
            .map(|(g, _)| g.to_owned())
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
            return self.fail_now(
                ti,
                &url,
                "This is not a valid web address.",
                kind,
                ErrorKind::Address,
            );
        };
        match u.scheme() {
            "http" | "https" | "file" => {}
            "about" if u.as_str() == "about:blank" => {
                self.commit_with_kind(ti, u.as_str(), "", TabContent::Blank, kind);
                return;
            }
            "resincore" if ShellPage::from_url(u.as_str()).is_some() => {
                if let Some(p) = ShellPage::from_url(u.as_str()) {
                    self.commit_with_kind(ti, p.url(), p.title(), TabContent::Shell(p), kind);
                }
                return;
            }
            _ => {
                return self.fail_now(
                    ti,
                    u.as_str(),
                    "This kind of address cannot be opened.",
                    kind,
                    ErrorKind::Address,
                );
            }
        }
        // A tab without a renderer gets one now, for the site asked for, so it starts while
        // the request runs; `start_document` switches it if the response is of another site.
        // At the renderer cap a new site waits for its response, which says whether it has
        // cookies (design §16.5).
        if self.tabs[ti].renderer.is_none() {
            let site = renderer_site(u.as_str());
            if self.joinable_group(&site).is_some() || self.group_count() < self.policy.renderer_cap
            {
                self.spawn(ti, &site);
            }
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
            https_first: false,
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

    fn fail_now(&mut self, ti: usize, url: &str, reason: &str, kind: NavKind, error: ErrorKind) {
        let content = TabContent::Error {
            url: url.to_owned(),
            reason: reason.to_owned(),
            kind: error,
        };
        self.commit_with_kind(ti, url, "", content, kind);
    }

    fn fail_navigation(&mut self, ti: usize, reason: &str) {
        let Some(p) = self.tabs.get_mut(ti).and_then(|t| t.loading.take()) else {
            return;
        };
        self.fail_now(ti, &p.url, reason, p.kind, ErrorKind::Network);
    }

    /// The tab's document request failed with `error`: the error page of its kind. A typed
    /// host whose `https://` cannot be reached securely asks whether to open `http://`.
    fn fail_net(&mut self, ti: usize, error: NetError) {
        let Some(p) = self.tabs.get_mut(ti).and_then(|t| t.loading.take()) else {
            return;
        };
        let not_secure = matches!(
            error,
            NetError::Connect | NetError::Tls | NetError::Timeout | NetError::Certificate
        );
        let insecure = if p.https_first && not_secure {
            p.url
                .strip_prefix("https://")
                .map(|rest| format!("http://{rest}"))
        } else {
            None
        };
        let kind = match (&insecure, error) {
            (Some(_), _) => ErrorKind::HttpsFirst,
            (None, NetError::Certificate) => ErrorKind::Certificate,
            (None, _) => ErrorKind::Network,
        };
        self.fail_now(ti, &p.url, net_reason(error), p.kind, kind);
        if let Some(http) = insecure.filter(|_| ti == self.active) {
            self.prompt = Some(http);
            self.prompt_note = PROMPT_NO_HTTPS;
            self.redraw_chrome();
        }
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
        self.session_dirty = true;
        self.page_dirty = true;
        self.star_dirty = true;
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
        // A new document has no edited fields (design §16.2).
        tab.form_state.clear();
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
        let engine = self.search.engine();
        match classify_with(text, engine.as_ref()) {
            Typed::Nothing => {}
            Typed::Open(url) => {
                let ti = self.active;
                // The address bar added the scheme to a typed host (HTTPS-first).
                let guessed = url.starts_with("https://")
                    && !text
                        .trim_start()
                        .get(..6)
                        .is_some_and(|s| s.eq_ignore_ascii_case("https:"));
                self.navigate(ti, url, NavKind::New, NetMethod::Get, None);
                if guessed && let Some(p) = self.tabs.get_mut(ti).and_then(|t| t.loading.as_mut()) {
                    p.https_first = true;
                }
            }
            Typed::Search(url) => {
                let ti = self.active;
                self.navigate(ti, url, NavKind::New, NetMethod::Get, None);
            }
            Typed::Ask(url) => {
                self.prompt = Some(url);
                self.prompt_note = PROMPT_NOT_URL;
                self.redraw_chrome();
            }
            Typed::Invalid => {
                let ti = self.active;
                let t = text.trim().to_owned();
                self.cancel_loading(ti, false);
                self.address.focused = false;
                self.focus = Focus::Content;
                self.fail_now(
                    ti,
                    &t,
                    "This is not a valid web address.",
                    NavKind::New,
                    ErrorKind::Address,
                );
            }
        }
    }

    // ---- Tabs ------------------------------------------------------------------------

    /// Open a tab at the end of the strip; returns its index.
    fn open_tab(&mut self, url: Option<String>, activate: bool) -> Option<usize> {
        if self.tabs.len() >= MAX_TABS {
            return None;
        }
        let mut id = TabId(self.next_tab);
        while self.tabs.iter().any(|t| t.id == id) {
            id = TabId(id.0.wrapping_add(1).max(1));
        }
        self.next_tab = id.0.wrapping_add(1).max(1);
        self.session_dirty = true;
        let mut tab = Tab::new(id);
        tab.shown_at = self.now;
        self.tabs.push(tab);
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
            if let Some(t) = self.tabs.get_mut(old) {
                t.shown_at = self.now;
            }
            self.set_tab_lifecycle(old, Lifecycle::Background);
            self.set_tab_lifecycle(ti, Lifecycle::Active);
        }
        self.tabs[ti].shown_at = self.now;
        self.active = ti;
        self.prompt = None;
        self.drag = None;
        self.capture = false;
        self.session_dirty = true;
        self.page_dirty = true;
        self.star_dirty = true;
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
        // A tab restored from the session loads when it is first shown.
        let t = &self.tabs[ti];
        if t.content == TabContent::Discarded && t.loading.is_none() {
            if self.started {
                self.reload(ti);
            } else {
                self.restore_pending = true;
            }
        }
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
        self.session_dirty = true;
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
        self.session_dirty = true;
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
        self.session_dirty = true;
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
        self.freeze_idle();
        self.begin_frame(t);
        self.wake_renderers(t);
        self.watch_scripts(t);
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

    /// Send the active page's renderer a frame time while it animates (css-animations
    /// design §4): one `BeginFrame` in flight at most; background tabs get none.
    fn begin_frame(&mut self, t: Monotonic) {
        let Some(r) = self.active_page_renderer() else {
            return;
        };
        let Some(c) = self.channels.get_mut(&r) else {
            return;
        };
        if !c.ready || !c.animating || c.frame_pending {
            return;
        }
        c.frame_pending = true;
        self.send_renderer(r, ToRenderer::BeginFrame { time_ms: t.0 });
    }

    /// Send `Wake` to every renderer whose timer is due (ADR 0028). Frozen tabs keep their
    /// wake until they thaw; background tabs are woken (their timers are clamped).
    fn wake_renderers(&mut self, t: Monotonic) {
        let due: Vec<RendererId> = self
            .channels
            .iter()
            .filter(|(_, c)| c.ready && c.wake_at.is_some_and(|w| w <= t))
            .filter(|(_, c)| {
                self.tab_index(c.tab)
                    .is_some_and(|ti| self.tabs[ti].lifecycle != Lifecycle::Frozen)
            })
            .map(|(&r, _)| r)
            .collect();
        for r in due {
            if let Some(c) = self.channels.get_mut(&r) {
                c.wake_at = None;
            }
            self.send_renderer(r, ToRenderer::Wake);
        }
    }

    /// Watch every renderer's busy count (design §10.4): one busy with the same message for
    /// [`HANG_AFTER_MS`] gets the "not responding" bar while its tab is active; one still busy
    /// [`KILL_AFTER_STOP_MS`] after "stop script" is ended like a crashed one.
    fn watch_scripts(&mut self, t: Monotonic) {
        let mut kill = Vec::new();
        for (&id, c) in self.channels.iter_mut() {
            let n = c.memory.script_count();
            if !c.ready || n % 2 == 0 {
                c.busy = None;
                c.stop_at = None;
                continue;
            }
            if c.busy.is_none_or(|(m, _)| m != n) {
                c.busy = Some((n, t));
                c.stop_at = None;
            }
            if c.stop_at
                .is_some_and(|s| t.0.saturating_sub(s.0) >= KILL_AFTER_STOP_MS)
            {
                kill.push(id);
            }
        }
        for id in kill {
            self.crash_renderer(id);
        }
        let shown = self.hang_state().is_some();
        if self.hang_shown != Some(shown) {
            self.hang_shown = Some(shown);
            self.refresh_bars();
        }
    }

    /// The active page's renderer while it has not responded for [`HANG_AFTER_MS`] (and the
    /// bar was not closed), and whether "stop script" was pressed.
    fn hang_state(&self) -> Option<(RendererId, bool)> {
        let r = self.active_page_renderer()?;
        let c = self.channels.get(&r)?;
        let (n, since) = c.busy?;
        let hung =
            self.now.0.saturating_sub(since.0) >= HANG_AFTER_MS && c.hang_dismissed != Some(n);
        hung.then_some((r, c.stop_at.is_some()))
    }

    /// When the next renderer timer is due, or the next look at a busy renderer (the shell
    /// ticks then); `None` if none waits.
    pub fn next_wake(&self) -> Option<Monotonic> {
        let busy = self
            .channels
            .values()
            .any(|c| c.ready && c.memory.script_count() % 2 == 1);
        let watch = busy.then(|| Monotonic(self.now.0.saturating_add(HANG_POLL_MS)));
        let timer = self
            .channels
            .values()
            .filter(|c| c.ready)
            .filter(|c| {
                self.tab_index(c.tab)
                    .is_some_and(|ti| self.tabs[ti].lifecycle != Lifecycle::Frozen)
            })
            .filter_map(|c| c.wake_at)
            .min();
        match (timer, watch) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// `true` while the active page animates: the shell should tick at the frame rate.
    pub fn wants_frames(&self) -> bool {
        self.active_page_renderer()
            .and_then(|r| self.channels.get(&r))
            .is_some_and(|c| c.ready && c.animating)
    }

    fn layout(&self) -> (Layout, Vec<bool>) {
        let pinned: Vec<bool> = self.tabs.iter().map(|t| t.pinned).collect();
        (
            Layout::with_caption(self.size.width, &pinned, self.window.caption),
            pinned,
        )
    }

    /// Light the window button under the pointer (`None`: none).
    fn set_caption_hover(&mut self, h: Option<WindowButton>) {
        if self.caption_hover != h {
            self.caption_hover = h;
            let r = PxRect::new(0, 0, self.size.width, chrome::TOOLBAR_H);
            self.out.push(ShellEffect::Redraw(r));
        }
    }

    /// The window's header for the OS (Windows hit testing, design of the custom caption): the
    /// chrome rows, the parts in them that take clicks (tabs, buttons, the address field, and
    /// the question box or suggestions while they hang over the strip), and the window
    /// buttons. Everything else in the header moves the window.
    pub fn caption_regions(&self) -> CaptionRegions {
        let (layout, _) = self.layout();
        let mut controls = layout.controls();
        if self.prompt.is_some() {
            controls.push(layout.prompt().0);
        }
        if self.suggestions_shown() {
            controls.extend(layout.suggestion_rows(self.suggestions.len()));
        }
        CaptionRegions {
            header: PxRect::new(0, 0, self.size.width, CHROME_H),
            controls,
            buttons: layout.window_buttons,
        }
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
                if self.suggestions_shown() && button == MouseButton::Primary {
                    let rows = layout.suggestion_rows(self.suggestions.len());
                    if let Some(i) = rows.iter().position(|r| r.contains(x, y)) {
                        return self.open_suggestion(i);
                    }
                }
                let mut hit = layout.hit(x, y, &pinned, self.active, self.prompt.is_some());
                if hit == Hit::Star && (self.star.is_none() || self.address.focused) {
                    hit = Hit::Address;
                }
                if hit == Hit::Content {
                    if let Some(i) = (0..self.bars.len()).find(|i| self.bar_rect(*i).contains(x, y))
                    {
                        if button == MouseButton::Primary {
                            self.click_bar(i, x, y);
                        }
                        return;
                    }
                    if button == MouseButton::Primary && self.click_page(x, y) {
                        return;
                    }
                }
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
                    Hit::Star => self.command(Command::ToggleBookmark),
                    Hit::Settings => self.command(Command::OpenSettings),
                    Hit::PromptOpen => self.command(Command::AcceptPrompt),
                    Hit::PromptCancel => self.command(Command::DismissPrompt),
                    Hit::Minimize if button == MouseButton::Primary => {
                        self.out.push(ShellEffect::Window(WindowOp::Minimize));
                    }
                    Hit::Maximize if button == MouseButton::Primary => {
                        self.out.push(ShellEffect::Window(WindowOp::ToggleMaximize));
                    }
                    Hit::CloseWindow if button == MouseButton::Primary => {
                        self.command(Command::Quit);
                    }
                    Hit::Caption
                        if button == MouseButton::Primary
                            && self.window.caption != CaptionStyle::Native =>
                    {
                        let op = if click_count >= 2 {
                            WindowOp::ToggleMaximize
                        } else {
                            WindowOp::Drag
                        };
                        self.out.push(ShellEffect::Window(op));
                    }
                    Hit::Prompt
                    | Hit::Caption
                    | Hit::Minimize
                    | Hit::Maximize
                    | Hit::CloseWindow => {}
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
                if !self.capture {
                    let (layout, _) = self.layout();
                    self.set_caption_hover(layout.window_button(x, y));
                }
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
                    "d" if ctrl => Some(Command::ToggleBookmark),
                    "r" if ctrl => Some(Command::Reload),
                    "c" if ctrl => Some(Command::Copy),
                    "x" if ctrl => Some(Command::Cut),
                    "v" if ctrl => Some(Command::Paste),
                    "a" if ctrl => Some(Command::SelectAll),
                    "," if ctrl => Some(Command::OpenSettings),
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
                    if self.custom_entry_active() {
                        let text = self.address.text.clone();
                        return self.submit_custom_engine(&text);
                    }
                    if let Some(i) = self.suggestion.filter(|_| self.suggestions_shown()) {
                        return self.open_suggestion(i);
                    }
                    let text = self.address.text.clone();
                    return self.submit(&text);
                }
                NamedKey::ArrowDown | NamedKey::ArrowUp if self.suggestions_shown() => {
                    let count = self.suggestions.len().max(1);
                    let down = matches!(n, NamedKey::ArrowDown);
                    self.suggestion = Some(match self.suggestion {
                        None if down => 0,
                        None => count - 1,
                        Some(i) if down => (i + 1) % count,
                        Some(i) => (i + count - 1) % count,
                    });
                    self.redraw_chrome();
                    return;
                }
                NamedKey::Escape => {
                    if self.prompt.is_some() {
                        return self.command(Command::DismissPrompt);
                    }
                    if self.custom_entry {
                        self.custom_entry = false;
                        self.custom_error = None;
                        self.page_dirty = true;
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
        if self.page_key(&key, mods) {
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
            Command::OpenSettings => self.open_settings(),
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
            Command::ToggleBookmark => self.toggle_bookmark(),
            Command::UpdateResult(status) => {
                self.update_dismissed = false;
                self.update = match status {
                    UpdateStatus::UpToDate | UpdateStatus::Failed => None,
                    s => Some(s),
                };
            }
            Command::DismissUpdateBar => self.update_dismissed = true,
            Command::StopScript => self.stop_script(),
            Command::DismissDownloadBar => self.download_bar = false,
        }
    }

    /// Bookmark the active page, or remove its bookmarks.
    fn toggle_bookmark(&mut self) {
        let Some(t) = self.tabs.get(self.active) else {
            return;
        };
        if t.content != TabContent::Page || !is_web(&t.url) {
            return;
        }
        let (url, title) = (t.url.clone(), t.title.clone());
        if self.profile.is_bookmarked(&url) {
            self.profile.remove_bookmarks(&url);
        } else {
            let now = self.wall_ms();
            self.profile.add_bookmark(&url, &title, now);
        }
        self.star_dirty = true;
        self.page_dirty = true;
    }

    /// Open suggestion `i` in the active tab.
    fn open_suggestion(&mut self, i: usize) {
        let Some(url) = self.suggestions.get(i).map(|v| v.url.clone()) else {
            return;
        };
        let ti = self.active;
        self.navigate(ti, url, NavKind::New, NetMethod::Get, None);
    }

    /// A primary click at (`x`, `y`) on bar `i`.
    fn click_bar(&mut self, i: usize, x: i32, y: i32) {
        let Some(bar) = self.bars.get(i) else {
            return;
        };
        let rects = chrome::bar_rects(&self.fonts, self.bar_rect(i), bar);
        let close = rects.last().copied().unwrap_or_default();
        let action = if close.contains(x, y) {
            Some(bar.close)
        } else {
            bar.items
                .iter()
                .zip(&rects)
                .find(|(_, r)| r.contains(x, y))
                .and_then(|(it, _)| it.action)
        };
        match action {
            Some(BarAction::ShowDownloads) => {
                self.open_tab(Some(ShellPage::Downloads.url().to_owned()), true);
            }
            Some(BarAction::OpenDownloadsFolder) => self.open_downloads_folder(),
            Some(BarAction::CloseDownloads) => self.download_bar = false,
            Some(BarAction::Restart) => self
                .out
                .push(ShellEffect::System(SystemRequest::RestartToUpdate)),
            Some(BarAction::CloseUpdate) => self.update_dismissed = true,
            Some(BarAction::StopScript) => self.stop_script(),
            Some(BarAction::CloseHang) => {
                if let Some(c) = self
                    .active_page_renderer()
                    .and_then(|r| self.channels.get_mut(&r))
                {
                    c.hang_dismissed = c.busy.map(|(n, _)| n);
                }
                self.refresh_bars();
            }
            None => {}
        }
    }

    /// A primary click at (`x`, `y`) on the browser page: `true` if it hit an action.
    fn click_page(&mut self, x: i32, y: i32) -> bool {
        let Some(page) = self.page.as_ref() else {
            return false;
        };
        let rects = chrome::page_rects(&self.fonts, self.content_rect(), page);
        let action = page
            .lines
            .iter()
            .zip(&rects)
            .find(|(l, r)| l.action.is_some() && r.contains(x, y))
            .and_then(|(l, _)| l.action.clone());
        match action {
            Some(a) => {
                self.run_page_action(a);
                true
            }
            None => false,
        }
    }

    fn run_page_action(&mut self, action: PageAction) {
        let ti = self.active;
        match action {
            PageAction::Open(url) => {
                self.navigate(ti, url, NavKind::New, NetMethod::Get, None);
            }
            PageAction::Reload => self.reload(ti),
            PageAction::OpenDownloadsFolder => self.open_downloads_folder(),
            PageAction::SetSearchEngine(id) => {
                let choice = if id == search::CUSTOM_ID {
                    search::stored_custom(&self.profile).map(SearchChoice::Custom)
                } else {
                    SearchChoice::by_id(&id)
                };
                if let Some(c) = choice {
                    self.custom_entry = false;
                    self.custom_error = None;
                    self.set_search_choice(c);
                }
            }
            PageAction::EnterCustomSearch => {
                let text = search::stored_custom(&self.profile)
                    .map(|e| format!("{} {}", e.name, e.template))
                    .unwrap_or_default();
                self.custom_entry = true;
                self.custom_error = None;
                self.page_dirty = true;
                self.set_focus(Focus::Address);
                self.address.set(&text);
                self.address.focus_all();
                self.redraw_chrome();
                self.refresh_page();
            }
        }
    }

    /// A key on a browser page (focus in the content area, no renderer page): Tab and
    /// Shift+Tab move the focus ring between the page's actions, Enter and Space run the
    /// focused one. `true` if the key was used.
    fn page_key(&mut self, key: &Key, mods: Modifiers) -> bool {
        if self.focus != Focus::Content || mods.has(Modifiers::CTRL) || mods.has(Modifiers::ALT) {
            return false;
        }
        let Some(page) = self.page.as_ref() else {
            return false;
        };
        let actions: Vec<usize> = page
            .lines
            .iter()
            .enumerate()
            .filter(|(_, l)| l.action.is_some())
            .map(|(i, _)| i)
            .collect();
        if actions.is_empty() {
            return false;
        }
        match key {
            Key::Named(NamedKey::Tab) => {
                let back = mods.has(Modifiers::SHIFT);
                let at = page
                    .focused
                    .and_then(|f| actions.iter().position(|i| *i == f));
                let n = actions.len();
                let next = match at {
                    None if back => n - 1,
                    None => 0,
                    Some(i) if back => (i + n - 1) % n,
                    Some(i) => (i + 1) % n,
                };
                if let Some(p) = self.page.as_mut() {
                    p.focused = actions.get(next).copied();
                }
                let r = self.content_rect();
                self.out.push(ShellEffect::Redraw(r));
                true
            }
            Key::Named(NamedKey::Enter | NamedKey::Space) => {
                let Some(action) = page
                    .focused
                    .and_then(|f| page.lines.get(f))
                    .and_then(|l| l.action.clone())
                else {
                    return false;
                };
                self.run_page_action(action);
                true
            }
            _ => false,
        }
    }

    /// The address bar takes a custom search engine: the settings page is shown.
    fn custom_entry_active(&self) -> bool {
        self.custom_entry
            && matches!(
                self.tabs.get(self.active).map(|t| &t.content),
                Some(TabContent::Shell(ShellPage::Settings))
            )
    }

    /// The custom search engine typed in the address bar: keep it and use it, or say why not.
    fn submit_custom_engine(&mut self, text: &str) {
        match search::parse_custom_entry(text) {
            Ok(e) => {
                self.custom_entry = false;
                self.custom_error = None;
                let url = self.address_url();
                self.address.set(&url);
                self.set_focus(Focus::Content);
                self.redraw_chrome();
                self.set_search_choice(SearchChoice::Custom(e));
            }
            Err(e) => {
                self.custom_error = Some(e.message());
                self.page_dirty = true;
                self.refresh_page();
            }
        }
    }

    /// Show `resincore://settings`: its tab if one is open, else a new tab.
    fn open_settings(&mut self) {
        let open = self
            .tabs
            .iter()
            .position(|t| t.content == TabContent::Shell(ShellPage::Settings));
        match open {
            Some(i) => {
                if i != self.active {
                    self.activate(i);
                }
            }
            None => {
                if let Some(ti) = self.open_tab(None, true) {
                    self.active = ti;
                    let url = ShellPage::Settings.url().to_owned();
                    self.navigate(ti, url, NavKind::New, NetMethod::Get, None);
                }
            }
        }
        self.set_focus(Focus::Content);
        self.redraw_chrome();
    }

    /// Ask the embedder to show the folder of the newest finished download (else the
    /// downloads folder).
    fn open_downloads_folder(&mut self) {
        let newest = self
            .downloads
            .iter()
            .rev()
            .filter(|d| d.info.state == DownloadState::Complete)
            .find_map(|d| d.info.path.as_ref()?.parent().map(PathBuf::from));
        let dir = newest.or_else(|| self.profile.downloads_dir().map(PathBuf::from));
        if let Some(dir) = dir {
            self.out
                .push(ShellEffect::System(SystemRequest::OpenFolder(dir)));
        }
    }

    // ---- After every event -----------------------------------------------------------

    /// Work that follows any event: deferred start-up, the update check, suggestions, the
    /// bookmark star, the session journal, the browser page and the bars.
    fn after_event(&mut self) {
        if !self.started && self.frame_shown {
            self.started = true;
            if std::mem::take(&mut self.restore_pending) {
                let ti = self.active;
                if self
                    .tabs
                    .get(ti)
                    .is_some_and(|t| t.content == TabContent::Discarded && t.loading.is_none())
                {
                    self.reload(ti);
                }
            }
        }
        self.maybe_check_update();
        self.refresh_suggestions();
        self.refresh_star();
        self.write_journal();
        if self.channels.len() != self.page_channels {
            self.page_channels = self.channels.len();
            self.page_dirty = true;
        }
        let shown = self
            .tabs
            .get(self.active)
            .map(|t| (t.id, t.content.clone()));
        if shown != self.page_for {
            self.page_for = shown;
            self.page_dirty = true;
        }
        // Typing a custom search engine ends when the address bar or the settings page loses
        // the focus.
        if self.custom_entry && (self.focus != Focus::Address || !self.custom_entry_active()) {
            self.custom_entry = false;
            self.custom_error = None;
            self.page_dirty = true;
        }
        self.refresh_page();
        self.refresh_bars();
    }

    fn maybe_check_update(&mut self) {
        if !self.started {
            return;
        }
        let now = self.wall_ms();
        let due = match self.last_update_check {
            None => true,
            // A clock set back checks again.
            Some(last) => now >= last.saturating_add(UPDATE_INTERVAL_MS) || now < last,
        };
        if due {
            self.last_update_check = Some(now);
            self.profile.set_setting_int(LAST_UPDATE_CHECK, now);
            self.out
                .push(ShellEffect::System(SystemRequest::CheckForUpdate));
        }
    }

    fn refresh_suggestions(&mut self) {
        let editing = self.focus == Focus::Address
            && self.address.focused
            && !self.address.all_selected
            && self.prompt.is_none()
            && !self.custom_entry;
        let text = if editing {
            self.address.text.trim().to_owned()
        } else {
            String::new()
        };
        if text == self.suggest_text {
            return;
        }
        let old = self.suggestions.len();
        self.suggest_text = text;
        self.suggestion = None;
        self.suggestions = if self.suggest_text.is_empty() {
            Vec::new()
        } else {
            let t = self.suggest_text.clone();
            self.profile.suggest(&t, MAX_SUGGESTIONS)
        };
        let n = old.max(self.suggestions.len());
        if n > 0 {
            let bottom = self.suggestions_bottom(n);
            self.out.push(ShellEffect::Redraw(PxRect::new(
                0,
                0,
                self.size.width,
                bottom,
            )));
        }
    }

    fn refresh_star(&mut self) {
        let url = self
            .tabs
            .get(self.active)
            .and_then(|t| (t.content == TabContent::Page && is_web(&t.url)).then(|| t.url.clone()));
        let url = url.filter(|_| self.started);
        if !self.star_dirty && url.as_deref().unwrap_or("") == self.star_url {
            return;
        }
        self.star_dirty = false;
        let star = url.as_deref().map(|u| self.profile.is_bookmarked(u));
        self.star_url = url.unwrap_or_default();
        if star != self.star {
            self.star = star;
            self.redraw_chrome();
        }
    }

    /// The session snapshot of tab `ti` (at most `MAX_ENTRIES_PER_TAB` entries around the
    /// current one; scroll and form state are not journaled yet).
    fn snapshot(&self, ti: usize) -> Option<TabSnapshot> {
        let t = self.tabs.get(ti)?;
        let all = t.history.entries();
        let cur = t.history.index().min(all.len().saturating_sub(1));
        let start = cur.saturating_sub(MAX_ENTRIES_PER_TAB - 1);
        let end = all.len().min(start + MAX_ENTRIES_PER_TAB);
        let entries = all
            .get(start..end)
            .unwrap_or_default()
            .iter()
            .map(|e| SessionEntry {
                url: if e.url.len() > resincore_store::MAX_URL_BYTES {
                    "about:blank".into()
                } else {
                    e.url.clone()
                },
                title: clip(&e.title, resincore_store::MAX_TITLE_BYTES),
                scroll_x: 0,
                scroll_y: 0,
                form_state: Vec::new(),
            })
            .collect();
        Some(TabSnapshot {
            id: u64::from(t.id.0),
            order: u32::try_from(ti).unwrap_or(u32::MAX),
            pinned: t.pinned,
            current: cur - start,
            entries,
        })
    }

    /// Bring the profile's session journal up to date (only what changed is written).
    fn write_journal(&mut self) {
        if !self.session_dirty || !self.profile.has_session() {
            return;
        }
        self.session_dirty = false;
        let snaps: Vec<TabSnapshot> = (0..self.tabs.len())
            .filter_map(|i| self.snapshot(i))
            .collect();
        let live: Vec<u64> = snaps.iter().map(|s| s.id).collect();
        let gone: Vec<u64> = self
            .journaled
            .keys()
            .filter(|id| !live.contains(*id))
            .copied()
            .collect();
        for id in gone {
            self.profile.remove_session_tab(id);
            self.journaled.remove(&id);
        }
        for s in snaps {
            if self.journaled.get(&s.id) != Some(&s) {
                self.profile.put_session_tab(&s);
                self.journaled.insert(s.id, s);
            }
        }
        let selected = self.tabs.get(self.active).map(|t| u64::from(t.id.0));
        if selected != self.journaled_selected {
            self.profile.set_session_selected(selected);
            self.journaled_selected = selected;
        }
        let stub = self.stub();
        if self.stub_written.as_ref() != Some(&stub) {
            self.profile.write_session_stub(&stub);
            self.stub_written = Some(stub);
        }
    }

    /// The session stub of the tabs now: their number and the active tab's address and title.
    fn stub(&self) -> SessionStub {
        let (selected_url, selected_title) = match self.tabs.get(self.active) {
            Some(t) if !t.url.is_empty() && t.content != TabContent::NewTab => {
                (t.url.clone(), t.title.clone())
            }
            _ => (String::new(), String::new()),
        };
        SessionStub {
            tab_count: u32::try_from(self.tabs.len()).unwrap_or(u32::MAX),
            selected_url,
            selected_title,
        }
    }

    fn mark_history_changed(&mut self) {
        if matches!(
            self.tabs.get(self.active).map(|t| &t.content),
            Some(TabContent::Shell(ShellPage::History))
        ) {
            self.page_dirty = true;
        }
    }

    /// Rebuild the browser page of the active tab; a changed page is drawn again.
    fn refresh_page(&mut self) {
        if !self.page_dirty {
            return;
        }
        self.page_dirty = false;
        let mut page = self.build_page();
        if let (Some(new), Some(old)) = (page.as_mut(), self.page.as_ref()) {
            new.focused = old
                .focused
                .filter(|f| new.lines.get(*f).is_some_and(|l| l.action.is_some()));
        }
        if page != self.page {
            self.page = page;
            let r = self.content_rect();
            self.out.push(ShellEffect::Redraw(r));
        }
    }

    fn build_page(&mut self) -> Option<PageView> {
        let t = self.tabs.get(self.active)?;
        let line = PageLine::new;
        let lines = match t.content.clone() {
            TabContent::Page => return None,
            TabContent::Blank | TabContent::Discarded => {
                return Some(PageView {
                    white: true,
                    lines: Vec::new(),
                    focused: None,
                });
            }
            TabContent::NewTab => vec![
                line(LineStyle::Heading, "New tab"),
                line(
                    LineStyle::Dim,
                    if self.search.engine().is_some() {
                        "Type a web address or search words in the bar above."
                    } else {
                        "Type a web address in the bar above."
                    },
                ),
            ],
            TabContent::Error { url, reason, kind } => match kind {
                ErrorKind::Address => vec![
                    line(LineStyle::Heading, "This page could not be opened"),
                    line(LineStyle::Dim, &url),
                    line(LineStyle::Dim, &reason),
                ],
                ErrorKind::Network => vec![
                    line(LineStyle::Heading, "This page could not be opened"),
                    line(LineStyle::Dim, &url),
                    line(LineStyle::Dim, &reason),
                    PageLine::action(LineStyle::Button, "Try again", PageAction::Reload),
                ],
                ErrorKind::Certificate => vec![
                    line(LineStyle::Heading, "This connection is not private"),
                    line(LineStyle::Dim, &url),
                    line(LineStyle::Text, &reason),
                    line(
                        LineStyle::Text,
                        "Someone may be pretending to be this site. The page was not loaded.",
                    ),
                    PageLine::action(LineStyle::Button, "Try again", PageAction::Reload),
                ],
                ErrorKind::HttpsFirst => vec![
                    line(LineStyle::Heading, "This site has no secure connection"),
                    line(LineStyle::Dim, &url),
                    line(LineStyle::Dim, &reason),
                    line(
                        LineStyle::Text,
                        "The question above opens it without a secure connection.",
                    ),
                ],
            },
            TabContent::Crashed => vec![
                line(LineStyle::Heading, "This page stopped working"),
                line(LineStyle::Dim, "Reload to try again."),
                PageLine::action(LineStyle::Button, "Reload", PageAction::Reload),
            ],
            TabContent::Shell(p) => self.shell_page(p),
        };
        Some(PageView {
            white: false,
            lines,
            focused: None,
        })
    }

    /// `resincore://settings`: one line per search engine; the one in use is plain text, the
    /// others are links that choose them.
    fn settings_lines(&self, lines: &mut Vec<PageLine>) {
        lines.push(PageLine::new(LineStyle::Text, "Search engine"));
        lines.push(PageLine::new(
            LineStyle::Dim,
            "Text typed in the address bar that is not a web address is searched with it.",
        ));
        let current = self.search.id();
        let choice = |lines: &mut Vec<PageLine>, id: &str, text: String| {
            if id == current {
                lines.push(PageLine::new(LineStyle::Text, &format!("In use: {text}")));
            } else {
                lines.push(PageLine::action(
                    LineStyle::Link,
                    &text,
                    PageAction::SetSearchEngine(id.to_owned()),
                ));
            }
        };
        choice(
            lines,
            search::NONE_ID,
            "No search engine (ask whether to open the text as an address)".into(),
        );
        for e in search::BUILT_IN_ENGINES {
            choice(lines, e.id, format!("{}  -  {}", e.name, e.template));
        }
        let custom = match &self.search {
            SearchChoice::Custom(e) => Some(e.clone()),
            _ => search::stored_custom(&self.profile),
        };
        if let Some(e) = custom {
            choice(
                lines,
                search::CUSTOM_ID,
                format!("{} (your own)  -  {}", e.name, e.template),
            );
        }
        lines.push(PageLine::action(
            LineStyle::Button,
            "Set your own search engine",
            PageAction::EnterCustomSearch,
        ));
        if self.custom_entry {
            lines.push(PageLine::new(
                LineStyle::Dim,
                "In the address bar, type a name, a space and an https address with %s for the                  search words, then press Enter. Esc cancels.",
            ));
            lines.push(PageLine::new(
                LineStyle::Dim,
                "Example: My search https://search.example/?q=%s",
            ));
        }
        if let Some(e) = self.custom_error {
            lines.push(PageLine::new(LineStyle::Text, e));
        }
        lines.push(PageLine::new(
            LineStyle::Dim,
            "Tab moves between choices, Enter picks one. Ctrl+, opens this page.",
        ));
    }

    fn shell_page(&mut self, page: ShellPage) -> Vec<PageLine> {
        let mut lines = vec![PageLine::new(LineStyle::Heading, page.title())];
        match page {
            ShellPage::History => {
                let items = self.profile.recent_history(MAX_PAGE_ITEMS);
                if items.is_empty() {
                    lines.push(PageLine::new(LineStyle::Dim, "No pages visited yet."));
                }
                for v in items {
                    let text = if v.title.is_empty() {
                        v.url.clone()
                    } else {
                        format!("{}  -  {}", v.title, v.url)
                    };
                    lines.push(PageLine::action(
                        LineStyle::Link,
                        &text,
                        PageAction::Open(v.url),
                    ));
                }
            }
            ShellPage::Bookmarks => {
                let items = self.profile.bookmarks(MAX_PAGE_ITEMS);
                if items.is_empty() {
                    lines.push(PageLine::new(
                        LineStyle::Dim,
                        "No bookmarks yet: the star in the address bar adds one.",
                    ));
                }
                for b in items {
                    let text = if b.title.is_empty() {
                        b.url.clone()
                    } else {
                        format!("{}  -  {}", b.title, b.url)
                    };
                    lines.push(PageLine::action(
                        LineStyle::Link,
                        &text,
                        PageAction::Open(b.url),
                    ));
                }
            }
            ShellPage::Downloads => {
                if self.profile.downloads_dir().is_some() {
                    lines.push(PageLine::action(
                        LineStyle::Button,
                        "Open folder",
                        PageAction::OpenDownloadsFolder,
                    ));
                }
                let records = self.profile.downloads(MAX_PAGE_ITEMS);
                // This run's downloads first (newest first), with live progress; then the
                // profile's older ones.
                let live: Vec<DownloadInfo> = self
                    .downloads
                    .iter()
                    .rev()
                    .map(|d| d.info.clone())
                    .collect();
                let mut shown = 0usize;
                for d in &live {
                    lines.push(PageLine::new(LineStyle::Text, &download_line(d)));
                    shown += 1;
                }
                for r in records {
                    if shown >= MAX_PAGE_ITEMS {
                        break;
                    }
                    if r.id != 0 && live.iter().any(|d| d.id == r.id) {
                        continue;
                    }
                    let info = DownloadInfo {
                        id: r.id,
                        name: std::path::Path::new(&r.target_path)
                            .file_name()
                            .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
                        url: r.url,
                        path: None,
                        state: r.state,
                        received: r.received_bytes,
                        total: r.total_bytes,
                    };
                    lines.push(PageLine::new(LineStyle::Text, &download_line(&info)));
                    shown += 1;
                }
                if shown == 0 {
                    lines.push(PageLine::new(LineStyle::Dim, "No downloads."));
                }
            }
            ShellPage::Settings => self.settings_lines(&mut lines),
            ShellPage::Sandbox => {
                let in_process = self.pools.is_none();
                lines.push(PageLine::new(
                    LineStyle::Text,
                    "Browser process: not sandboxed (it hands out what the others may use)",
                ));
                let net = sandbox_text(self.net_sandbox.as_ref(), in_process);
                lines.push(PageLine::new(
                    LineStyle::Text,
                    &format!("Network process: {net}"),
                ));
                let mut sites: Vec<&str> =
                    self.channels.values().map(|c| c.site.as_str()).collect();
                sites.sort_unstable();
                sites.dedup();
                if sites.is_empty() {
                    lines.push(PageLine::new(LineStyle::Dim, "No renderer is running."));
                }
                for site in sites.into_iter().take(MAX_PAGE_ITEMS) {
                    let level = sandbox_text(self.sandbox.get(site), in_process);
                    lines.push(PageLine::new(
                        LineStyle::Text,
                        &format!("Renderer for {site}: {level}"),
                    ));
                }
            }
        }
        lines
    }

    /// "Stop script" for the active page (design §10.4): the renderer sees the flag at its
    /// next safepoint; if it is still busy [`KILL_AFTER_STOP_MS`] later it is ended.
    fn stop_script(&mut self) {
        let Some(r) = self.active_page_renderer() else {
            return;
        };
        let now = self.now;
        if let Some(c) = self.channels.get_mut(&r) {
            if c.busy.is_some() && c.stop_at.is_none() {
                c.memory.stop_script();
                c.stop_at = Some(now);
            }
        }
        self.refresh_bars();
    }

    /// The bars to show, bottom first; changes are drawn again.
    fn refresh_bars(&mut self) {
        let mut bars = Vec::new();
        if let Some((_, stopping)) = self.hang_state() {
            let items = if stopping {
                vec![BarItem {
                    text: "Stopping the script of this page…".into(),
                    button: false,
                    action: None,
                }]
            } else {
                vec![
                    BarItem {
                        text: "This page is not responding.".into(),
                        button: false,
                        action: None,
                    },
                    BarItem {
                        text: "Stop script".into(),
                        button: true,
                        action: Some(BarAction::StopScript),
                    },
                ]
            };
            bars.push(BarView {
                items,
                close: BarAction::CloseHang,
            });
        }
        let latest = self.downloads.last().filter(|_| self.download_bar);
        if let Some(d) = latest {
            let name = if d.info.name.is_empty() {
                d.info.url.as_str()
            } else {
                d.info.name.as_str()
            };
            let mut items = vec![BarItem {
                text: format!("{name}: {}", download_state_text(&d.info)),
                button: false,
                action: None,
            }];
            if d.info.state == DownloadState::Complete {
                items.push(BarItem {
                    text: "Open folder".into(),
                    button: true,
                    action: Some(BarAction::OpenDownloadsFolder),
                });
            }
            items.push(BarItem {
                text: "All downloads".into(),
                button: true,
                action: Some(BarAction::ShowDownloads),
            });
            bars.push(BarView {
                items,
                close: BarAction::CloseDownloads,
            });
        }
        if !self.update_dismissed {
            let items = match &self.update {
                Some(UpdateStatus::Available(v)) => vec![BarItem {
                    text: format!(
                        "Update available: version {v}. It is downloaded in the background."
                    ),
                    button: false,
                    action: None,
                }],
                Some(UpdateStatus::Staged(v)) => vec![
                    BarItem {
                        text: format!("Restart to finish updating to version {v}."),
                        button: false,
                        action: None,
                    },
                    BarItem {
                        text: "Restart".into(),
                        button: true,
                        action: Some(BarAction::Restart),
                    },
                ],
                _ => Vec::new(),
            };
            if !items.is_empty() {
                bars.push(BarView {
                    items,
                    close: BarAction::CloseUpdate,
                });
            }
        }
        if bars == self.bars {
            return;
        }
        let n = bars.len().max(self.bars.len());
        self.bars = bars;
        if n > 0 {
            let top = self.bar_rect(n - 1);
            let bottom = self.size.height;
            let r = PxRect::new(
                0,
                top.y,
                self.size.width,
                bottom.saturating_sub(top.y.max(0) as u32),
            );
            self.out.push(ShellEffect::Redraw(r));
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
        self.frame_shown = true;
        let content = self.content_rect();
        let area = intersect(clip, content);
        if !is_empty(area) {
            self.composite_content(out, content, area);
            let rects: Vec<PxRect> = (0..self.bars.len()).map(|i| self.bar_rect(i)).collect();
            for (bar, r) in self.bars.iter().zip(rects) {
                let vis = intersect(intersect(r, area), content);
                if !is_empty(vis) {
                    chrome::draw_bar(out, r, bar, &mut self.fonts, vis, self.window.theme);
                }
            }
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
        let suggestions: Vec<(String, String)> = self.suggestions();
        let view = ChromeView {
            tabs: &tabs,
            active: self.active,
            can_back,
            can_forward,
            loading,
            address: &self.address,
            prompt: self.prompt.as_deref(),
            prompt_note: self.prompt_note,
            star: self.star,
            suggestions: &suggestions,
            suggestion_selected: self.suggestion,
            now: self.now.0,
            caption: self.window.caption,
            maximized: self.window.maximized,
            hover: self.caption_hover,
            theme: self.window.theme,
        };
        chrome::draw_chrome(out, &view, &mut self.fonts, clip);
    }

    fn composite_content(&mut self, out: &mut Canvas, content: PxRect, area: PxRect) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if let Some(p) = &self.page {
            chrome::draw_page(out, content, p, &mut self.fonts, area, self.window.theme);
            return;
        }
        out.fill_rect_px(
            area.x,
            area.y,
            area.width.min(i32::MAX as u32) as i32,
            area.height.min(i32::MAX as u32) as i32,
            resincore_gfx::Rgba::WHITE,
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

    #[test]
    fn web_font_cors() {
        let page = origin_of("https://a.example/index.html");
        let page = page.as_str();
        let font = "https://fonts.example/f.woff2";
        assert!(cors_allows(page, font, Some("*")));
        assert!(cors_allows(page, font, Some(" https://a.example ")));
        assert!(!cors_allows(page, font, Some("https://b.example")));
        assert!(!cors_allows(page, font, None));
        // Redirected back to the page's own origin: no header needed.
        assert!(cors_allows(page, "https://a.example/f.woff2", None));
    }
}
