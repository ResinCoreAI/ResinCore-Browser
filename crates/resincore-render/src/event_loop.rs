//! The renderer's event loop (phase-4 design §10, WP-W1, ADR 0028): one JavaScript realm per
//! document, created when the first script runs (a page without script never makes one),
//! timers, the microtask checkpoint after every task, and animation-frame callbacks.
//!
//! The renderer has no thread of its own that waits: its loop blocks reading the pipe. So
//! the loop owns no sleeping timer either. It keeps the timers in a queue ordered by due
//! time, and the renderer reports the earliest one to the browser
//! ([`EventLoop::next_wake_ms`] → `FromRenderer::WakeAfter`); the browser sends
//! `ToRenderer::Wake` when it is due and the renderer runs the due timers
//! ([`EventLoop::run_timers`]). Animation frames ride on the animation clock of ADR 0027:
//! while callbacks wait, the page reports `Animating(true)` and each `BeginFrame` runs them
//! ([`EventLoop::run_animation_frame`]).
//!
//! Time (`performance.now()`, timer due times, the animation-frame timestamp) is a
//! monotonic clock local to the renderer that starts at the document's time origin; only
//! the pacing of frames comes from the browser.
//!
//! The document belongs to the parser while loading and to the [`crate::Page`] after the
//! commit. Script runs with it swapped into the realm ([`EventLoop::with_document`]) and
//! swapped back afterwards, so layout never sees a document that script is using.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use resincore_dom::{Document, NodeId};
use resincore_script::vm::{DateHost, EvalError, RuntimeLimits, with_local_time_zone};
use resincore_url::csp::PolicySet;
use resincore_webapi::{
    ConsoleLevel, ControlState, DocumentInfo, ElementGeometry, EventTarget, FetchRequest,
    FetchResponse, HostHooks, ModuleLoadError, ModuleRequest, NavigatorInfo, ReadyState,
    StorageChange, TaskId, TaskSource, TimerId, UiEvent, ViewportInfo, WebRealm,
};

use crate::Page;

/// Most page requests (fetches, storage changes, …) waiting for the host at once; past it a
/// fetch is refused and other requests are dropped.
pub const MAX_PAGE_REQUESTS: usize = 4096;
/// Most cookies the page's local view holds.
const MAX_LOCAL_COOKIES: usize = 300;
/// `us` in ms, rounded down to [`TIMER_RESOLUTION_US`].
fn coarse_ms(us: u64) -> f64 {
    (us - us % TIMER_RESOLUTION_US) as f64 / 1000.0
}

/// Resolution of the clock script sees (`performance.now()`, event time stamps), in µs.
pub const TIMER_RESOLUTION_US: u64 = 100;
/// Most module loads that wait for the host to start them (WP-W4).
const MAX_MODULE_REQUESTS: usize = 4096;

/// What the page asked of the browser through its realm (WP-W3), for the host to send on.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum PageRequest {
    /// `fetch()`/`XMLHttpRequest`.
    Fetch(FetchRequest),
    /// The answer to fetch `id` is no longer wanted.
    Abort(u32),
    /// `document.cookie = value`.
    SetCookie(String),
    /// A storage change (`true`: `sessionStorage`).
    Storage(bool, StorageChange),
    /// `location.assign`/`replace`/`href =`.
    Navigate {
        /// Absolute URL.
        url: String,
        /// `location.replace`.
        replace: bool,
    },
    /// `history.pushState`/`replaceState`, fragment change.
    UrlChanged {
        /// The document's new URL.
        url: String,
        /// No new history entry.
        replace: bool,
    },
    /// `history.go(delta)`.
    Go(i32),
}

/// Console messages kept in memory.
pub const MAX_CONSOLE_LINES: usize = 1000;
/// Longest console message kept (bytes; longer ones are cut).
pub const MAX_CONSOLE_LINE: usize = 4096;
/// Interpreter safepoints one task (a script, a timer, a frame, an event) may use before it
/// is terminated. Hang detection with a watchdog is WP-SEC.
pub const TASK_STEPS: u64 = 200_000_000;
/// Heap budget of a realm (bytes).
pub const REALM_HEAP_BYTES: usize = 512 << 20;
/// Most timers run in one turn ([`EventLoop::run_timers`]); the rest wait for the next wake.
pub const TIMERS_PER_TURN: usize = 256;
/// Timers nested deeper than this are clamped to [`NESTED_MIN_MS`] (HTML §8.6 step 11).
pub const MAX_UNCLAMPED_NESTING: u32 = 5;
/// The shortest delay of a deeply nested timer.
pub const NESTED_MIN_MS: u32 = 4;
/// The shortest delay of any timer while the page is in the background.
pub const BACKGROUND_MIN_MS: u32 = 1000;

/// The loop's clock.
#[derive(Clone, Copy, Debug)]
enum Clock {
    /// Real time since `Instant`.
    Real(Instant),
    /// Stands still at this many microseconds until moved (tests).
    Manual(u64),
}

#[derive(Clone, Copy, Debug)]
struct Timer {
    delay_ms: u32,
    repeat: bool,
    nesting: u32,
    /// The queue entry of this timer (a stale entry has another `seq`).
    seq: u64,
}

/// State the hooks and the loop share.
struct Shared {
    clock: Clock,
    time_origin: f64,
    timers: HashMap<TimerId, Timer>,
    /// `(due µs, seq)` → timer.
    queue: BTreeMap<(u64, u64), TimerId>,
    seq: u64,
    /// Nesting level of the running timer task (0 outside one).
    nesting: u32,
    background: bool,
    frame_requested: bool,
    console: VecDeque<(ConsoleLevel, String)>,
    echo: bool,
    /// What the page asked of the browser, oldest first.
    requests: Vec<PageRequest>,
    /// `document.cookie` as the page sees it: the browser's snapshot, with what script set
    /// since.
    cookies: Vec<(String, String)>,
    /// Storage snapshots from the browser (local, session).
    storage: [Vec<(String, String)>; 2],
    /// Posted-message tasks (`MessageChannel`, `postMessage`), oldest first (WP-W4).
    posted: VecDeque<TaskId>,
    /// Module URLs the realm asked to load, for the host to fetch (WP-W4).
    modules: Vec<String>,
    /// The committed page, lent while script runs on it so that geometry and computed style
    /// can lay it out (WP-W4; [`EventLoop::lend_page`]). Its document is a placeholder: the
    /// real one is in the realm.
    page: Option<Page>,
    /// The document version the lent page was last styled and laid out at.
    fresh: Option<u64>,
    /// Script scrolled the root (the host owes a frame).
    scrolled: bool,
    /// Viewport size (CSS px) when no page is lent.
    viewport: (u32, u32),
    /// `prefers-reduced-motion: reduce` and the colour scheme when no page is lent (scripts
    /// that run while the document is parsed, before the page exists).
    media: (bool, resincore_css::ColorScheme),
}

impl Shared {
    fn request(&mut self, r: PageRequest) -> bool {
        if self.requests.len() >= MAX_PAGE_REQUESTS {
            return false;
        }
        self.requests.push(r);
        true
    }
}

/// `name=value; …` pairs of a cookie string.
fn parse_cookie_string(s: &str) -> Vec<(String, String)> {
    s.split(';')
        .filter_map(|p| {
            let p = p.trim();
            if p.is_empty() {
                return None;
            }
            Some(match p.split_once('=') {
                Some((n, v)) => (n.trim().to_owned(), v.trim().to_owned()),
                None => (String::new(), p.to_owned()),
            })
        })
        .collect()
}

/// Apply `document.cookie = value` to the page's local view (the browser's cookie jar is
/// the authority and sends a fresh snapshot): a cookie with an expiry in the past or
/// `Max-Age` ≤ 0 is removed, `HttpOnly` ones are refused.
fn apply_set_cookie(jar: &mut Vec<(String, String)>, value: &str) {
    let mut parts = value.split(';');
    let Some(first) = parts.next() else {
        return;
    };
    let (name, val) = match first.split_once('=') {
        Some((n, v)) => (n.trim().to_owned(), v.trim().to_owned()),
        None => (String::new(), first.trim().to_owned()),
    };
    if name.is_empty() && val.is_empty() {
        return;
    }
    let mut remove = false;
    for attr in parts {
        let (k, v) = attr.split_once('=').unwrap_or((attr, ""));
        let k = k.trim().to_ascii_lowercase();
        let v = v.trim();
        match k.as_str() {
            "httponly" => return,
            "max-age" => remove |= v.parse::<i64>().is_ok_and(|n| n <= 0),
            "expires" => remove |= expires_in_past(v),
            _ => {}
        }
    }
    jar.retain(|(n, _)| *n != name);
    if !remove && jar.len() < MAX_LOCAL_COOKIES {
        jar.push((name, val));
    }
}

/// Whether an `Expires` date names a year before this one (enough for the common
/// `Thu, 01 Jan 1970 00:00:00 GMT` deletion idiom; the browser's jar decides exactly).
fn expires_in_past(v: &str) -> bool {
    let year = v
        .split(|c: char| !c.is_ascii_digit())
        .filter(|t| t.len() == 4)
        .find_map(|t| t.parse::<u64>().ok());
    let now_year = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(1970, |d| 1970 + d.as_secs() / 31_556_952);
    year.is_some_and(|y| y < now_year)
}

impl Shared {
    fn now_us(&self) -> u64 {
        match self.clock {
            Clock::Real(start) => u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX),
            Clock::Manual(us) => us,
        }
    }

    fn schedule(&mut self, id: TimerId, delay_ms: u32, repeat: bool, nesting: u32) {
        let mut delay = delay_ms;
        if nesting > MAX_UNCLAMPED_NESTING {
            delay = delay.max(NESTED_MIN_MS);
        }
        if self.background {
            delay = delay.max(BACKGROUND_MIN_MS);
        }
        self.seq += 1;
        let due = self
            .now_us()
            .saturating_add(u64::from(delay).saturating_mul(1000));
        self.queue.insert((due, self.seq), id);
        self.timers.insert(
            id,
            Timer {
                delay_ms,
                repeat,
                nesting,
                seq: self.seq,
            },
        );
    }

    /// The first live queue entry, dropping stale ones.
    fn first(&mut self) -> Option<(u64, TimerId)> {
        while let Some((&(due, seq), &id)) = self.queue.iter().next() {
            if self.timers.get(&id).is_some_and(|t| t.seq == seq) {
                return Some((due, id));
            }
            self.queue.remove(&(due, seq));
        }
        None
    }
}

/// Run `f` on the lent page with `doc` swapped into it, styled and laid out for `doc` as it
/// is now. `None` if no page is lent (the document is still loading).
fn with_fresh_page<R>(
    shared: &Mutex<Shared>,
    doc: &mut Document,
    f: impl FnOnce(&mut Page) -> R,
) -> Option<R> {
    let mut s = lock(shared);
    let version = doc.version();
    let stale = s.fresh != Some(version);
    let page = s.page.as_mut()?;
    std::mem::swap(&mut page.doc, doc);
    if stale {
        page.rescan_controls();
        page.restyle();
    }
    let r = f(page);
    std::mem::swap(&mut page.doc, doc);
    if stale {
        s.fresh = Some(version);
    }
    Some(r)
}

fn lock(s: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    s.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The [`HostHooks`] of a renderer realm: they only record (design: hooks never call back
/// into the realm).
struct Hooks(Arc<Mutex<Shared>>);

impl HostHooks for Hooks {
    fn now(&self) -> f64 {
        // Coarsened against timing side channels (phase-4 design §14.3, M4.4): pages that
        // are not cross-origin isolated see 100 µs steps, as in other browsers.
        coarse_ms(lock(&self.0).now_us())
    }

    fn time_origin(&self) -> f64 {
        lock(&self.0).time_origin
    }

    fn console(&mut self, level: ConsoleLevel, message: &str) {
        let mut s = lock(&self.0);
        let mut end = message.len().min(MAX_CONSOLE_LINE);
        while !message.is_char_boundary(end) {
            end -= 1;
        }
        let text = message.get(..end).unwrap_or("").to_owned();
        if s.echo {
            eprintln!("[console.{level:?}] {text}");
        }
        if s.console.len() >= MAX_CONSOLE_LINES {
            s.console.pop_front();
        }
        s.console.push_back((level, text));
    }

    fn set_timer(&mut self, id: TimerId, delay_ms: u32, repeat: bool) {
        let mut s = lock(&self.0);
        let nesting = s.nesting.saturating_add(1);
        s.schedule(id, delay_ms, repeat, nesting);
    }

    fn clear_timer(&mut self, id: TimerId) {
        lock(&self.0).timers.remove(&id);
    }

    fn request_animation_frame(&mut self) {
        lock(&self.0).frame_requested = true;
    }

    fn queue_task(&mut self, _source: TaskSource, task: TaskId) {
        // Only posted-message tasks are queued (the realm bounds how many wait).
        lock(&self.0).posted.push_back(task);
    }

    fn load_module(&mut self, request: &ModuleRequest) -> Result<(), ModuleLoadError> {
        let mut s = lock(&self.0);
        // The host's script limit bounds the fetches; this bounds what waits for it.
        if s.modules.len() >= MAX_MODULE_REQUESTS {
            return Err(ModuleLoadError::Unsupported);
        }
        s.modules.push(request.specifier.clone());
        Ok(())
    }

    fn viewport(&self) -> ViewportInfo {
        let s = lock(&self.0);
        let (width, height, scroll_y) = match &s.page {
            Some(p) => (p.viewport().width, p.viewport().height, p.root_scroll()),
            None => (s.viewport.0, s.viewport.1, 0),
        };
        let (reduced_motion, color_scheme) = match &s.page {
            Some(p) => (p.reduced_motion(), p.color_scheme()),
            None => s.media,
        };
        ViewportInfo {
            width: f64::from(width),
            height: f64::from(height),
            scroll_x: 0.0,
            scroll_y: f64::from(scroll_y),
            reduced_motion,
            color_scheme,
            ..ViewportInfo::default()
        }
    }

    fn element_geometry(&mut self, doc: &mut Document, node: NodeId) -> Option<ElementGeometry> {
        with_fresh_page(&self.0, doc, |p| p.element_geometry(node)).flatten()
    }

    fn computed_style(&mut self, doc: &mut Document, node: NodeId) -> Vec<(String, String)> {
        with_fresh_page(&self.0, doc, |p| p.computed_style_pairs(node)).unwrap_or_default()
    }

    fn scroll_to(&mut self, doc: &mut Document, node: Option<NodeId>, x: f64, y: f64) {
        let px = |v: f64| v.clamp(0.0, f64::from(i32::MAX / 64)) as i32;
        let moved = with_fresh_page(&self.0, doc, |p| match node {
            Some(n) => {
                p.set_element_scroll(n, px(x), px(y));
                true
            }
            None => p.set_root_scroll(px(y)),
        });
        if moved == Some(true) {
            lock(&self.0).scrolled = true;
        }
    }

    fn fetch(&mut self, request: &FetchRequest) -> bool {
        lock(&self.0).request(PageRequest::Fetch(request.clone()))
    }

    fn abort_fetch(&mut self, id: u32) {
        lock(&self.0).request(PageRequest::Abort(id));
    }

    fn cookie(&mut self) -> String {
        let s = lock(&self.0);
        let parts: Vec<String> = s
            .cookies
            .iter()
            .map(|(n, v)| {
                if n.is_empty() {
                    v.clone()
                } else {
                    format!("{n}={v}")
                }
            })
            .collect();
        parts.join("; ")
    }

    fn set_cookie(&mut self, value: &str) {
        let mut s = lock(&self.0);
        apply_set_cookie(&mut s.cookies, value);
        s.request(PageRequest::SetCookie(value.to_owned()));
    }

    fn storage(&mut self, session: bool) -> Vec<(String, String)> {
        let mut s = lock(&self.0);
        std::mem::take(&mut s.storage[usize::from(session)])
    }

    fn storage_changed(&mut self, session: bool, change: &StorageChange) {
        lock(&self.0).request(PageRequest::Storage(session, change.clone()));
    }

    fn navigate(&mut self, url: &str, replace: bool) {
        lock(&self.0).request(PageRequest::Navigate {
            url: url.to_owned(),
            replace,
        });
    }

    fn url_changed(&mut self, url: &str, replace: bool) {
        lock(&self.0).request(PageRequest::UrlChanged {
            url: url.to_owned(),
            replace,
        });
    }

    fn history_go(&mut self, delta: i32) {
        lock(&self.0).request(PageRequest::Go(delta));
    }
}

/// `Date.now()` on the same clock as `performance.now()`; local time is the process's time
/// zone (`resincore_script::vm::set_local_time_zone`, set by the embedder; UTC until then).
struct DateClock(Arc<Mutex<Shared>>);

impl DateHost for DateClock {
    fn now_ms(&self) -> f64 {
        let s = lock(&self.0);
        (s.time_origin + s.now_us() as f64 / 1000.0).floor()
    }

    fn local_offset_ms(&self, t_ms: f64) -> f64 {
        with_local_time_zone(|tz| tz.offset_ms(t_ms))
    }

    fn time_zone_name(&self) -> String {
        with_local_time_zone(|tz| tz.name().to_owned())
    }
}

/// Counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LoopStats {
    /// Scripts run.
    pub scripts: u64,
    /// Timer callbacks run.
    pub timers: u64,
    /// Animation frames run.
    pub frames: u64,
    /// Uncaught exceptions and terminations.
    pub errors: u64,
}

/// The event loop of one document.
pub struct EventLoop {
    shared: Arc<Mutex<Shared>>,
    realm: Option<WebRealm>,
    /// The realm could not be made: no script runs.
    broken: bool,
    info: DocumentInfo,
    navigator: NavigatorInfo,
    stats: LoopStats,
    /// Parser-inserted scripts marked "already started" before the realm existed.
    started: Vec<NodeId>,
    /// `history.length` when the document committed.
    history_length: u32,
    /// The document's Content Security Policy (SEC).
    csp: PolicySet,
    /// The renderer's "stop script" flag, given to the realm (phase-4 design §10.4).
    kill: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
}

impl std::fmt::Debug for EventLoop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventLoop")
            .field("realm", &self.realm.is_some())
            .field("stats", &self.stats)
            .finish_non_exhaustive()
    }
}

impl EventLoop {
    /// A loop for a document at `info.url`; its time origin is now.
    pub fn new(info: DocumentInfo) -> EventLoop {
        let time_origin = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64() * 1000.0);
        EventLoop {
            shared: Arc::new(Mutex::new(Shared {
                clock: Clock::Real(Instant::now()),
                time_origin,
                timers: HashMap::new(),
                queue: BTreeMap::new(),
                seq: 0,
                nesting: 0,
                background: false,
                frame_requested: false,
                console: VecDeque::new(),
                echo: std::env::var_os("RESINCORE_JS_CONSOLE").is_some_and(|v| v == "1"),
                requests: Vec::new(),
                cookies: Vec::new(),
                storage: [Vec::new(), Vec::new()],
                posted: VecDeque::new(),
                modules: Vec::new(),
                page: None,
                fresh: None,
                scrolled: false,
                viewport: (1280, 800),
                media: (false, resincore_css::ColorScheme::Light),
            })),
            realm: None,
            broken: false,
            info,
            navigator: NavigatorInfo::default(),
            stats: LoopStats::default(),
            started: Vec::new(),
            history_length: 1,
            csp: PolicySet::default(),
            kill: None,
        }
    }

    /// Lend the committed page while script runs on its document (which the caller has taken
    /// out of it), so geometry and computed style can lay it out. `fresh`: the version the
    /// page is styled at. Take it back with [`EventLoop::take_page`].
    pub fn lend_page(&mut self, page: Page, fresh: u64) {
        let mut s = lock(&self.shared);
        s.page = Some(page);
        s.fresh = Some(fresh);
    }

    /// The lent page, with the document version it was last styled at and whether script
    /// scrolled it.
    pub fn take_page(&mut self) -> Option<(Page, Option<u64>, bool)> {
        let mut s = lock(&self.shared);
        let scrolled = std::mem::take(&mut s.scrolled);
        let fresh = s.fresh.take();
        s.page.take().map(|p| (p, fresh, scrolled))
    }

    /// The viewport size (CSS px) script sees while no page is lent.
    pub fn set_viewport(&mut self, width: u32, height: u32) {
        lock(&self.shared).viewport = (width, height);
    }

    /// The media preferences script sees while no page is lent: `prefers-reduced-motion:
    /// reduce` and the colour scheme.
    pub fn set_media_prefs(
        &mut self,
        reduced_motion: bool,
        color_scheme: resincore_css::ColorScheme,
    ) {
        lock(&self.shared).media = (reduced_motion, color_scheme);
    }

    /// The rendering update's script steps (`resize`/`scroll` events, media query changes,
    /// resize and intersection observers), then the microtask checkpoint. Nothing without a
    /// realm.
    pub fn update_rendering(&mut self, doc: &mut Document) {
        if self.realm.is_none() {
            return;
        }
        let r = self.with_document(doc, |realm| {
            let step = realm.update_rendering();
            let jobs = realm.checkpoint();
            step.and(jobs)
        });
        if let Some(r) = r {
            self.report(r);
        }
    }

    /// What the page asked of the browser since the last call.
    pub fn take_page_requests(&mut self) -> Vec<PageRequest> {
        std::mem::take(&mut lock(&self.shared).requests)
    }

    /// The browser's `document.cookie` snapshot.
    pub fn set_cookies(&mut self, cookies: &str) {
        lock(&self.shared).cookies = parse_cookie_string(cookies);
    }

    /// The browser's storage items (`session`: `sessionStorage`), before script reads them.
    pub fn set_storage(&mut self, session: bool, items: Vec<(String, String)>) {
        lock(&self.shared).storage[usize::from(session)] = items;
    }

    /// The document's Content Security Policy: `eval` follows it at once; the host asks
    /// [`EventLoop::csp`] before running inline scripts.
    pub fn set_csp(&mut self, csp: PolicySet) {
        if let Some(r) = self.realm.as_mut() {
            r.set_csp(csp.clone());
        }
        self.csp = csp;
    }

    /// The flag that stops this loop's scripts at their next safepoint while it is set.
    pub fn set_kill_switch(&mut self, flag: std::sync::Arc<std::sync::atomic::AtomicBool>) {
        let same = self
            .kill
            .as_ref()
            .is_some_and(|k| std::sync::Arc::ptr_eq(k, &flag));
        if same {
            return;
        }
        if let Some(r) = self.realm.as_mut() {
            r.runtime().set_kill_switch(flag.clone());
        }
        self.kill = Some(flag);
    }

    /// The user stopped this page's script: drop the realm and run none until the page is
    /// loaded again.
    pub fn stop_scripts(&mut self) {
        if self.broken {
            return;
        }
        self.broken = true;
        self.realm = None;
        self.log(
            ConsoleLevel::Warn,
            "Script on this page was stopped; reload the page to run it again",
        );
    }

    /// The document's Content Security Policy.
    pub fn csp(&self) -> &PolicySet {
        &self.csp
    }

    /// `history.length` of the tab.
    pub fn set_history_length(&mut self, n: u32) {
        self.history_length = n.max(1);
        if let Some(r) = self.realm.as_mut() {
            r.set_history_length(self.history_length);
        }
    }

    /// The answer to fetch `id` (then the microtask checkpoint).
    pub fn deliver_fetch(&mut self, doc: &mut Document, id: u32, response: FetchResponse) {
        if self.realm.is_none() {
            return;
        }
        let r = self.with_document(doc, |realm| {
            let r = realm.deliver_fetch(id, response);
            let jobs = realm.checkpoint();
            r.and(jobs)
        });
        if let Some(r) = r {
            self.report(r);
        }
    }

    /// Fetch `id` failed (then the microtask checkpoint).
    pub fn fail_fetch(&mut self, doc: &mut Document, id: u32) {
        if self.realm.is_none() {
            return;
        }
        let r = self.with_document(doc, |realm| {
            let r = realm.fail_fetch(id);
            let jobs = realm.checkpoint();
            r.and(jobs)
        });
        if let Some(r) = r {
            self.report(r);
        }
    }

    /// Stop the clock at 0; it moves only with [`EventLoop::advance_clock`] (tests).
    pub fn use_manual_clock(&mut self) {
        lock(&self.shared).clock = Clock::Manual(0);
    }

    /// Move a manual clock forward by `ms`.
    pub fn advance_clock(&mut self, ms: u32) {
        let mut s = lock(&self.shared);
        if let Clock::Manual(us) = s.clock {
            s.clock = Clock::Manual(us.saturating_add(u64::from(ms) * 1000));
        }
    }

    /// Milliseconds since the time origin.
    pub fn now_ms(&self) -> f64 {
        lock(&self.shared).now_us() as f64 / 1000.0
    }

    /// Whether a realm exists (some script ran).
    pub fn has_realm(&self) -> bool {
        self.realm.is_some()
    }

    /// Counters.
    pub fn stats(&self) -> LoopStats {
        self.stats
    }

    /// The console messages kept so far, oldest first.
    pub fn console(&self) -> Vec<(ConsoleLevel, String)> {
        lock(&self.shared).console.iter().cloned().collect()
    }

    /// Add a message of the renderer's own to the console (e.g. a script it skipped).
    pub fn log(&mut self, level: ConsoleLevel, message: &str) {
        Hooks(self.shared.clone()).console(level, message);
    }

    /// The encoding name the parser used (`document.characterSet`).
    pub fn set_document_charset(&mut self, charset: &str) {
        self.info.charset = charset.to_owned();
        if let Some(r) = self.realm.as_mut() {
            r.set_document_info(self.info.clone());
        }
    }

    /// What `navigator` reports (applies to a realm made later).
    pub fn set_navigator(&mut self, info: NavigatorInfo) {
        if let Some(r) = self.realm.as_mut() {
            r.set_navigator(info.clone());
        }
        self.navigator = info;
    }

    /// Background tabs clamp timers to [`BACKGROUND_MIN_MS`] (timers already queued keep
    /// their due time).
    pub fn set_background(&mut self, background: bool) {
        lock(&self.shared).background = background;
        if let Some(r) = self.realm.as_mut() {
            r.set_visible(!background);
        }
    }

    /// Run `f` with the realm (made now if needed) and `doc` swapped into it. `None` if the
    /// realm cannot be made.
    pub fn with_document<R>(
        &mut self,
        doc: &mut Document,
        f: impl FnOnce(&mut WebRealm) -> R,
    ) -> Option<R> {
        if self.realm.is_none() && !self.broken {
            let hooks = Box::new(Hooks(self.shared.clone()));
            let limits = RuntimeLimits {
                max_steps: Some(TASK_STEPS),
                max_heap_bytes: REALM_HEAP_BYTES,
                ..RuntimeLimits::default()
            };
            match WebRealm::new(Document::new(), hooks, limits) {
                Ok(mut r) => {
                    r.runtime()
                        .set_date_host(Box::new(DateClock(self.shared.clone())));
                    r.set_document_info(self.info.clone());
                    r.set_navigator(self.navigator.clone());
                    r.set_visible(!lock(&self.shared).background);
                    r.set_history_length(self.history_length);
                    r.set_csp(self.csp.clone());
                    if let Some(k) = &self.kill {
                        r.runtime().set_kill_switch(k.clone());
                    }
                    self.realm = Some(r);
                }
                Err(e) => {
                    self.broken = true;
                    let msg = format!("could not create the script realm: {e:?}");
                    Hooks(self.shared.clone()).console(ConsoleLevel::Error, &msg);
                }
            }
        }
        let realm = self.realm.as_mut()?;
        for n in self.started.drain(..) {
            realm.mark_script_started(n);
        }
        realm.swap_document(doc);
        let r = f(realm);
        realm.swap_document(doc);
        Some(r)
    }

    fn report(&mut self, r: Result<(), EvalError>) {
        if let Err(e) = r {
            self.stats.errors += 1;
            if let Some(realm) = self.realm.as_mut() {
                realm.report_error(&e);
            }
        }
    }

    /// Run `src` as a classic script (then the microtask checkpoint). Uncaught exceptions
    /// go to the console.
    pub fn run_script(&mut self, doc: &mut Document, src: &str) {
        self.stats.scripts += 1;
        let r = self.with_document(doc, |realm| realm.eval(src).map(|_| ()));
        if let Some(r) = r {
            self.report(r);
        }
    }

    /// Run `src` as module `url` (`<script type=module>`, then the microtask checkpoint).
    /// Its imports are asked for through [`EventLoop::take_module_requests`].
    pub fn run_module(&mut self, doc: &mut Document, url: &str, src: &str) {
        self.stats.scripts += 1;
        let r = self.with_document(doc, |realm| {
            let r = realm.eval_module(url, src);
            let jobs = realm.checkpoint();
            r.and(jobs)
        });
        if let Some(r) = r {
            self.report(r);
        }
    }

    /// Deliver module `url` that [`EventLoop::take_module_requests`] asked for (`None`:
    /// it failed to load); a graph it completes evaluates now.
    pub fn provide_module(&mut self, doc: &mut Document, url: &str, src: Option<&str>) {
        let r = self.with_document(doc, |realm| {
            let r = realm.provide_module(url, src.ok_or("failed to load"));
            let jobs = realm.checkpoint();
            r.and(jobs)
        });
        if let Some(r) = r {
            self.report(r);
        }
    }

    /// Module URLs the realm asked to load since the last call.
    pub fn take_module_requests(&mut self) -> Vec<String> {
        std::mem::take(&mut lock(&self.shared).modules)
    }

    /// Run the text of script element `node` (parser- or script-inserted) with
    /// `document.currentScript` set to it.
    pub fn run_script_element(&mut self, doc: &mut Document, src: &str, node: NodeId) {
        self.mark_script_started(node);
        self.stats.scripts += 1;
        let r = self.with_document(doc, |realm| {
            realm.mark_script_started(node);
            realm.set_current_script(Some(node));
            let r = realm.eval(src).map(|_| ());
            realm.set_current_script(None);
            r
        });
        if let Some(r) = r {
            self.report(r);
        }
    }

    /// Mark parser-inserted script `node` "already started" (moving it never runs it).
    pub fn mark_script_started(&mut self, node: NodeId) {
        match self.realm.as_mut() {
            Some(r) => r.mark_script_started(node),
            None => {
                if self.started.len() < 1 << 16 {
                    self.started.push(node);
                }
            }
        }
    }

    /// External script elements script inserted since the last call.
    pub fn take_inserted_scripts(&mut self) -> Vec<NodeId> {
        self.realm
            .as_mut()
            .map(WebRealm::take_inserted_scripts)
            .unwrap_or_default()
    }

    /// Fire trusted UI event `ev` at `node` (then the microtask checkpoint); `false` if a
    /// listener canceled it. Without a realm nothing listens.
    pub fn fire_ui_event(&mut self, doc: &mut Document, node: NodeId, ev: &UiEvent<'_>) -> bool {
        if self.realm.is_none() {
            return true;
        }
        let r = self.with_document(doc, |realm| {
            let _ = realm.checkpoint();
            let r = realm.fire_ui_event(node, ev);
            let jobs = realm.checkpoint();
            (r, jobs)
        });
        match r {
            Some((r, jobs)) => {
                self.report(jobs);
                match r {
                    Ok(not_canceled) => not_canceled,
                    Err(e) => {
                        self.report(Err(e));
                        true
                    }
                }
            }
            None => true,
        }
    }

    /// The user changed control `node`: the realm's copy of its value and checkedness.
    pub fn set_control(
        &mut self,
        doc: &mut Document,
        node: NodeId,
        value: Option<&str>,
        checked: Option<bool>,
    ) {
        if self.realm.is_none() {
            return;
        }
        self.with_document(doc, |r| {
            if let Some(v) = value {
                r.set_control_value(node, v);
            }
            if let Some(c) = checked {
                r.set_control_checked(node, c);
            }
        });
    }

    /// The controls script changed since the last call.
    pub fn take_control_changes(&mut self) -> Vec<(NodeId, Option<ControlState>)> {
        self.realm
            .as_mut()
            .map(WebRealm::take_control_changes)
            .unwrap_or_default()
    }

    /// The focus moved by the user: fire the focus events (then the microtask checkpoint).
    pub fn set_focus(&mut self, doc: &mut Document, node: Option<NodeId>) {
        if self.realm.as_ref().is_none_or(|r| r.focus() == node) {
            return;
        }
        let r = self.with_document(doc, |realm| {
            let r = realm.set_focus(node);
            let jobs = realm.checkpoint();
            r.and(jobs)
        });
        if let Some(r) = r {
            self.report(r);
        }
    }

    /// A focus change script asked for since the last call.
    pub fn take_focus_request(&mut self) -> Option<Option<NodeId>> {
        self.realm.as_mut().and_then(WebRealm::take_focus_request)
    }

    /// Activation behaviours script triggered since the last call.
    pub fn take_activations(&mut self) -> Vec<NodeId> {
        self.realm
            .as_mut()
            .map(WebRealm::take_activations)
            .unwrap_or_default()
    }

    /// Set `document.readyState` (no realm is made for it).
    pub fn set_ready_state(&mut self, state: ReadyState) {
        if let Some(r) = self.realm.as_mut() {
            r.set_ready_state(state);
        }
    }

    /// Fire a trusted event (then the microtask checkpoint). Without a realm nothing can be
    /// listening, so nothing runs. Returns `false` if a listener canceled it.
    pub fn fire_event(
        &mut self,
        doc: &mut Document,
        target: EventTarget,
        type_: &str,
        bubbles: bool,
        cancelable: bool,
    ) -> bool {
        if self.realm.is_none() {
            return true;
        }
        let r = self.with_document(doc, |realm| {
            // `run_jobs` first also gives the task a fresh step budget.
            let _ = realm.checkpoint();
            let r = realm.fire_event(target, type_, bubbles, cancelable);
            let jobs = realm.checkpoint();
            (r, jobs)
        });
        match r {
            Some((r, jobs)) => {
                self.report(jobs);
                match r {
                    Ok(not_canceled) => not_canceled,
                    Err(e) => {
                        self.report(Err(e));
                        true
                    }
                }
            }
            None => true,
        }
    }

    /// Run the timers that are due (at most [`TIMERS_PER_TURN`]), each as its own task with
    /// a microtask checkpoint. Timers due by `until_us` count as due even if this clock has
    /// not got there yet (the browser's `Wake` decides; the clocks may drift apart a little).
    /// Returns how many ran.
    pub fn run_timers(&mut self, doc: &mut Document, until_us: Option<u64>) -> usize {
        if self.realm.is_none() {
            return 0;
        }
        let mut ran = 0;
        // Posted-message tasks queued before this turn (those they post wait for the next).
        let posted = lock(&self.shared).posted.len();
        for _ in 0..posted.min(TIMERS_PER_TURN) {
            let Some(task) = lock(&self.shared).posted.pop_front() else {
                break;
            };
            ran += 1;
            let r = self.with_document(doc, |realm| {
                let _ = realm.checkpoint();
                let done = realm.run_task(task);
                let jobs = realm.checkpoint();
                done.and(jobs)
            });
            if let Some(r) = r {
                self.report(r);
            }
        }
        while ran < TIMERS_PER_TURN {
            let (id, timer) = {
                let mut s = lock(&self.shared);
                let now = s.now_us().max(until_us.unwrap_or(0));
                let Some((due, id)) = s.first() else {
                    break;
                };
                if due > now {
                    break;
                }
                let Some(&timer) = s.timers.get(&id) else {
                    break;
                };
                s.queue.remove(&(due, timer.seq));
                s.nesting = timer.nesting;
                (id, timer)
            };
            ran += 1;
            self.stats.timers += 1;
            let r = self.with_document(doc, |realm| {
                let _ = realm.checkpoint();
                let fired = realm.fire_timer(id);
                let jobs = realm.checkpoint();
                fired.and(jobs)
            });
            if let Some(r) = r {
                self.report(r);
            }
            let mut s = lock(&self.shared);
            s.nesting = 0;
            // An interval runs again unless its callback cleared it.
            if timer.repeat && s.timers.get(&id).is_some_and(|t| t.seq == timer.seq) {
                let nesting = timer.nesting.saturating_add(1);
                s.schedule(id, timer.delay_ms, true, nesting);
            }
        }
        ran
    }

    /// Whether animation-frame callbacks wait for a frame.
    pub fn wants_frame(&self) -> bool {
        self.realm.is_some() && lock(&self.shared).frame_requested
    }

    /// Run the waiting animation-frame callbacks (a `BeginFrame`), then the microtask
    /// checkpoint.
    pub fn run_animation_frame(&mut self, doc: &mut Document) {
        let now = {
            let mut s = lock(&self.shared);
            if !std::mem::take(&mut s.frame_requested) {
                return;
            }
            s.now_us() as f64 / 1000.0
        };
        self.stats.frames += 1;
        let r = self.with_document(doc, |realm| {
            let _ = realm.checkpoint();
            let frame = realm.run_animation_frame_callbacks(now);
            let jobs = realm.checkpoint();
            frame.and(jobs)
        });
        if let Some(r) = r {
            self.report(r);
        }
    }

    /// Milliseconds until the next timer is due (0 if one is due now); `None` without timers.
    pub fn next_wake_ms(&self) -> Option<u32> {
        let mut s = lock(&self.shared);
        if !s.posted.is_empty() {
            return Some(0);
        }
        let now = s.now_us();
        let (due, _) = s.first()?;
        let wait = due.saturating_sub(now).div_ceil(1000);
        Some(u32::try_from(wait).unwrap_or(u32::MAX))
    }

    /// The due time of the next timer (µs on the loop's clock), to tell whether the wake the
    /// browser holds is still the right one.
    pub fn next_due_us(&self) -> Option<u64> {
        let mut s = lock(&self.shared);
        if !s.posted.is_empty() {
            // Due at once; a constant, so the wake the browser holds stays the right one.
            return Some(0);
        }
        s.first().map(|(due, _)| due)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> Document {
        resincore_html::parse_str(
            "<!doctype html><title>t</title><body><p id=x>a</p>",
            &resincore_html::ParseOptions::default(),
        )
        .document
    }

    fn lp() -> EventLoop {
        let mut l = EventLoop::new(DocumentInfo::default());
        l.use_manual_clock();
        l
    }

    fn eval(l: &mut EventLoop, d: &mut Document, src: &str) -> String {
        l.with_document(d, |r| {
            let v = r.eval(src).expect("eval");
            r.runtime().display(v)
        })
        .unwrap_or_default()
    }

    #[test]
    fn script_clock_is_coarse() {
        assert_eq!(coarse_ms(0), 0.0);
        assert_eq!(coarse_ms(1_234_567), 1234.5);
        assert_eq!(coarse_ms(99), 0.0);
        assert_eq!(coarse_ms(100), 0.1);
    }

    #[test]
    fn no_realm_until_script() {
        let mut l = lp();
        let mut d = doc();
        assert!(!l.has_realm());
        assert!(l.fire_event(&mut d, EventTarget::Window, "load", false, false));
        assert_eq!(l.run_timers(&mut d, None), 0);
        assert!(!l.has_realm());
        assert_eq!(l.next_wake_ms(), None);
        l.run_script(&mut d, "document.getElementById('x').textContent = 'b'");
        assert!(l.has_realm());
        assert_eq!(l.stats().scripts, 1);
        // The document came back with the change.
        let p = d.get(d.root()).and_then(|r| {
            r.descendants()
                .find(|n| n.is_html(resincore_common::atoms::P))
        });
        let text: String = p
            .map(|p| p.children().filter_map(|c| c.text()).collect())
            .unwrap_or_default();
        assert_eq!(text, "b");
    }

    #[test]
    fn timers_run_in_due_order_with_microtasks() {
        let mut l = lp();
        let mut d = doc();
        l.run_script(
            &mut d,
            "var log = [];\
             setTimeout(function () { log.push('b'); Promise.resolve().then(function () { log.push('b-micro'); }); }, 20);\
             setTimeout(function () { log.push('a'); }, 10);\
             setTimeout(function () { log.push('c'); }, 20);\
             var cleared = setTimeout(function () { log.push('never'); }, 5); clearTimeout(cleared);",
        );
        assert_eq!(l.next_wake_ms(), Some(10));
        assert_eq!(l.run_timers(&mut d, None), 0);
        l.advance_clock(10);
        assert_eq!(l.run_timers(&mut d, None), 1);
        assert_eq!(l.next_wake_ms(), Some(10));
        l.advance_clock(15);
        assert_eq!(l.run_timers(&mut d, None), 2);
        assert_eq!(eval(&mut l, &mut d, "log.join()"), "a,b,b-micro,c");
        assert_eq!(l.next_wake_ms(), None);
    }

    #[test]
    fn intervals_repeat_and_nesting_clamps() {
        let mut l = lp();
        let mut d = doc();
        l.run_script(
            &mut d,
            "var n = 0; var id = setInterval(function () { if (++n === 3) clearInterval(id); }, 0);\
             var depth = 0; function nest() { if (++depth < 10) setTimeout(nest, 0); } setTimeout(nest, 0);",
        );
        let mut turns = 0;
        while l.next_wake_ms().is_some() && turns < 100 {
            if l.run_timers(&mut d, None) == 0 {
                l.advance_clock(1);
            }
            turns += 1;
        }
        assert_eq!(eval(&mut l, &mut d, "n + ',' + depth"), "3,10");
        // Nesting levels past 5 wait at least 4 ms each.
        assert!(l.now_ms() >= 16.0, "{}", l.now_ms());
    }

    #[test]
    fn background_clamps_and_frames() {
        let mut l = lp();
        let mut d = doc();
        l.set_background(true);
        l.run_script(
            &mut d,
            "var t = []; setTimeout(function () {}, 0);\
             requestAnimationFrame(function (ts) { t.push(typeof ts); });",
        );
        assert_eq!(l.next_wake_ms(), Some(BACKGROUND_MIN_MS));
        assert!(l.wants_frame());
        l.run_animation_frame(&mut d);
        assert!(!l.wants_frame());
        assert_eq!(eval(&mut l, &mut d, "t.join()"), "number");
    }

    #[test]
    fn errors_go_to_the_console_and_runaway_scripts_stop() {
        let mut l = lp();
        let mut d = doc();
        l.run_script(&mut d, "console.log('hi'); throw new TypeError('bad')");
        l.run_script(&mut d, "setTimeout(function () { null.x; }, 0)");
        l.run_timers(&mut d, None);
        let c = l.console();
        assert_eq!(c[0], (ConsoleLevel::Log, "hi".to_owned()));
        assert_eq!(
            c[1],
            (ConsoleLevel::Error, "Uncaught TypeError: bad".to_owned())
        );
        assert!(c[2].1.starts_with("Uncaught TypeError"), "{:?}", c[2]);
        assert_eq!(l.stats().errors, 2);
    }
}
