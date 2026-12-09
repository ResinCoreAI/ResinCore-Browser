//! The network service (phase-3 design §4.5, §11.6): handles [`ToNet`] and produces
//! [`FromNet`] events on a channel.
//!
//! - **Worker pool** of blocking threads (ADR 0003, owner default §23.3): at most
//!   [`NetConfig::max_per_host`] requests per host and [`NetConfig::max_total`] in all.
//!   Threads are started on demand, never more than `max_total`. Waiting requests are served
//!   by priority (document > stylesheet > font > image > download), then in arrival order.
//! - **Per request:** HSTS upgrade, HTTPS-first for documents, cookies (`Cookie` attached
//!   and `Set-Cookie` stored on every redirect hop), the HTTP cache, redirects followed here
//!   (not by [`Client`]) so each hop sees cookies, HSTS and `SameSite`, ORB, and response
//!   header filtering (`Set-Cookie` never leaves the service).
//! - **Cancellation:** [`NetService::cancel`] reports `Failed(Cancelled)` at once; nothing
//!   else is sent for that request afterwards. A blocked read still ends only at its timeout.
//! - **Persistence:** cookies and HSTS through [`NetStore`]; the cache manages its own files
//!   in `cache_dir`.
//!
//! No system proxy in phase 3. Bodies are read whole by [`Client`] and then sent in
//! ≤ 64 KiB chunks, so `DownloadProgress` arrives after the body is complete.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use resincore_ipc::codec::{BoundedString, BoundedVec};
use resincore_ipc::net::{
    Credentials, DataKind, Destination, FromNet, Header, MAX_HEADERS, NetError, NetMethod, ToNet,
};
use resincore_ipc::renderer::{Bytes, IpcUrl};
use resincore_ipc::types::{BodyId, ReqId};
use resincore_url::{Site, Url};

use crate::cache::{CacheConfig, CacheKey, HttpCache, Lookup};
use crate::cookie::{CookieChange, CookieContext, CookieJar, StoredCookie};
use crate::hsts::{HstsEntry, HstsStore, upgrade_to_https};
use crate::{Client, Error, Headers, Limits, Method, Request, orb};

/// Events the service sends: the messages of the IPC contract.
pub type NetEvent = FromNet;

/// Persistence of cookies and HSTS entries. `resincore-browser` implements it on
/// `resincore-store`; [`MemoryStore`] is an in-memory implementation for tests.
pub trait NetStore: Send {
    /// Every stored cookie.
    fn load_cookies(&mut self) -> Vec<StoredCookie>;
    /// Apply changes (persistent cookies only).
    fn save_cookie_changes(&mut self, changes: &[CookieChange]);
    /// Every stored HSTS entry.
    fn load_hsts(&mut self) -> Vec<HstsEntry>;
    /// Insert or replace the entry for `entry.host`; a removal (see
    /// [`HstsEntry::is_removal`]) deletes it.
    fn save_hsts(&mut self, entry: &HstsEntry);
}

#[derive(Debug, Default)]
struct MemoryInner {
    cookies: Vec<StoredCookie>,
    hsts: Vec<HstsEntry>,
}

/// A [`NetStore`] in memory. Clones share their contents, so a test can keep one clone and
/// give another to the service.
#[derive(Clone, Debug, Default)]
pub struct MemoryStore {
    inner: Arc<Mutex<MemoryInner>>,
}

impl MemoryStore {
    /// An empty store.
    pub fn new() -> MemoryStore {
        MemoryStore::default()
    }

    fn lock(&self) -> MutexGuard<'_, MemoryInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The stored cookies.
    pub fn cookies(&self) -> Vec<StoredCookie> {
        self.lock().cookies.clone()
    }

    /// The stored HSTS entries.
    pub fn hsts(&self) -> Vec<HstsEntry> {
        self.lock().hsts.clone()
    }

    /// Add an HSTS entry (as if loaded from disk).
    pub fn add_hsts(&self, entry: HstsEntry) {
        self.save_entry(&entry);
    }

    fn save_entry(&self, entry: &HstsEntry) {
        let mut inner = self.lock();
        inner.hsts.retain(|e| e.host != entry.host);
        if !entry.is_removal() {
            inner.hsts.push(entry.clone());
        }
    }
}

impl NetStore for MemoryStore {
    fn load_cookies(&mut self) -> Vec<StoredCookie> {
        self.cookies()
    }

    fn save_cookie_changes(&mut self, changes: &[CookieChange]) {
        let mut inner = self.lock();
        for change in changes {
            match change {
                CookieChange::Upsert(c) => {
                    let key = (&c.name, &c.domain, c.host_only, &c.path, &c.partition);
                    inner.cookies.retain(|o| {
                        (&o.name, &o.domain, o.host_only, &o.path, &o.partition) != key
                    });
                    inner.cookies.push(c.clone());
                }
                CookieChange::Remove(k) => inner.cookies.retain(|o| {
                    !(o.name == k.name
                        && o.domain == k.domain
                        && o.host_only == k.host_only
                        && o.path == k.path
                        && o.partition == k.partition)
                }),
            }
        }
    }

    fn load_hsts(&mut self) -> Vec<HstsEntry> {
        self.hsts()
    }

    fn save_hsts(&mut self, entry: &HstsEntry) {
        self.save_entry(entry);
    }
}

/// Settings of a [`NetService`].
#[derive(Clone, Debug)]
pub struct NetConfig {
    /// `User-Agent`.
    pub user_agent: String,
    /// Most requests in flight to one host (design §11.6: 6).
    pub max_per_host: usize,
    /// Most requests in flight in all, and most worker threads (design §11.6: 16).
    pub max_total: usize,
    /// Most requests waiting; more are refused with [`NetRefused::QueueFull`].
    pub max_queued: usize,
    /// Connect, read and write timeout.
    pub timeout: Duration,
    /// Most redirects followed (Fetch Standard: 20).
    pub max_redirects: u8,
    /// Response limits.
    pub limits: Limits,
    /// Cache size limits.
    pub cache: CacheConfig,
    /// HTTPS-first: a `GET`/`HEAD` document request for `http:` is tried over `https:`
    /// first; if that fails at the DNS, connect, TLS or certificate level the request falls
    /// back to `http:` (the response URL then says `http:`) and the host is not upgraded
    /// again this session. Hosts with HSTS are always upgraded and never fall back.
    pub https_first: bool,
    /// Stack size of worker threads.
    pub worker_stack: usize,
}

impl Default for NetConfig {
    fn default() -> Self {
        NetConfig {
            user_agent: crate::DEFAULT_USER_AGENT.to_owned(),
            max_per_host: 6,
            max_total: 16,
            max_queued: 4096,
            timeout: Duration::from_secs(30),
            max_redirects: 20,
            limits: Limits::default(),
            cache: CacheConfig::default(),
            https_first: true,
            worker_stack: 1024 * 1024,
        }
    }
}

/// Why a request was refused before it started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetRefused {
    /// The URL does not parse.
    BadUrl,
    /// Only `http` and `https` are fetched.
    BadScheme,
    /// The request carried `Cookie` (or `Cookie2`); cookies are the service's own.
    ForbiddenHeader,
    /// A header name or value is invalid.
    BadHeader,
    /// A site string does not parse.
    BadSite,
    /// The id is already in use by a request that has not finished.
    DuplicateId,
    /// Too many requests waiting.
    QueueFull,
    /// A body on a method that has none.
    BadBody,
}

/// A validated request.
#[derive(Clone, Debug)]
pub struct FetchRequest {
    /// Id chosen by the browser (unique among unfinished requests).
    pub id: ReqId,
    /// URL (`http` or `https`).
    pub url: Url,
    /// Method.
    pub method: NetMethod,
    /// Extra headers (validated; never `Cookie`).
    pub headers: Headers,
    /// Body (`POST` only).
    pub body: Option<Vec<u8>>,
    /// What the request is for.
    pub destination: Destination,
    /// Top-level site; `None` = the request's own site (first party).
    pub top_level_site: Option<Site>,
    /// Site of the initiating document; `None` = browser-initiated (typed URL, bookmark).
    pub initiator_site: Option<Site>,
    /// Cookie mode.
    pub credentials: Credentials,
}

/// Request headers the browser may not set: the service or the client owns them.
const DROPPED_HEADERS: &[&str] = &[
    "accept-charset",
    "accept-encoding",
    "access-control-request-headers",
    "access-control-request-method",
    "connection",
    "content-length",
    "date",
    "expect",
    "host",
    "keep-alive",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "via",
    "user-agent",
];

impl FetchRequest {
    /// A `GET` for `destination` with no extra headers, first-party, cookies included.
    pub fn new(id: ReqId, url: Url, destination: Destination) -> FetchRequest {
        FetchRequest {
            id,
            url,
            method: NetMethod::Get,
            headers: Headers::new(),
            body: None,
            destination,
            top_level_site: None,
            initiator_site: None,
            credentials: Credentials::Include,
        }
    }

    /// Validate a [`ToNet::Fetch`]. Other messages give `None`.
    pub fn from_ipc(msg: ToNet) -> Option<Result<FetchRequest, NetRefused>> {
        let ToNet::Fetch {
            req,
            url,
            method,
            headers,
            body,
            destination,
            top_level_site,
            initiator_site,
            credentials,
        } = msg
        else {
            return None;
        };
        Some((|| {
            let url = Url::parse(url.as_str()).map_err(|_| NetRefused::BadUrl)?;
            // A site or an origin serialization (`https://www.example.com`) both give the
            // site of that URL.
            let site = |s: &str| {
                Url::parse(s)
                    .ok()
                    .filter(|u| matches!(u.scheme(), "http" | "https"))
                    .and_then(|u| resincore_url::site(&u))
                    .ok_or(NetRefused::BadSite)
            };
            let top = if top_level_site.as_str().is_empty() {
                None
            } else {
                Some(site(top_level_site.as_str())?)
            };
            let initiator = match initiator_site {
                Some(s) => Some(site(s.as_str())?),
                None => None,
            };
            let mut h = Headers::new();
            for (n, v) in headers.as_slice() {
                h.push(n.as_str(), v.as_str())
                    .map_err(|_| NetRefused::BadHeader)?;
            }
            let r = FetchRequest {
                id: req,
                url,
                method,
                headers: h,
                body: body.map(BoundedVec::into_vec),
                destination,
                top_level_site: top,
                initiator_site: initiator,
                credentials,
            };
            r.validate()?;
            Ok(r)
        })())
    }

    fn validate(&self) -> Result<(), NetRefused> {
        if !matches!(self.url.scheme(), "http" | "https") || self.url.host_str().is_none() {
            return Err(NetRefused::BadScheme);
        }
        for (n, _) in self.headers.iter() {
            if n.eq_ignore_ascii_case("cookie") || n.eq_ignore_ascii_case("cookie2") {
                return Err(NetRefused::ForbiddenHeader);
            }
        }
        if self.body.is_some() && matches!(self.method, NetMethod::Get | NetMethod::Head) {
            return Err(NetRefused::BadBody);
        }
        Ok(())
    }

    fn priority(&self) -> u8 {
        match self.destination {
            Destination::Document => 0,
            Destination::Stylesheet | Destination::Script | Destination::Fetch => 1,
            Destination::Font => 2,
            Destination::Image => 3,
            Destination::Download => 4,
        }
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Per-request state shared by the worker and [`NetService::cancel`]. Events are sent while
/// holding `finished`, so a cancellation and a worker never interleave.
struct Ticket {
    finished: Mutex<bool>,
}

struct Job {
    req: FetchRequest,
    seq: u64,
    host: String,
    ticket: Arc<Ticket>,
}

#[derive(Default)]
struct Scheduler {
    queue: VecDeque<Job>,
    active_per_host: HashMap<String, usize>,
    active: usize,
    idle: usize,
    threads: usize,
    seq: u64,
    tickets: HashMap<ReqId, Arc<Ticket>>,
    stopping: bool,
}

struct Shared {
    config: NetConfig,
    client: Client,
    sched: Mutex<Scheduler>,
    wake: Condvar,
    events: Sender<FromNet>,
    jar: Mutex<CookieJar>,
    hsts: Mutex<HstsStore>,
    cache: Mutex<HttpCache>,
    store: Mutex<Box<dyn NetStore>>,
    /// Hosts whose HTTPS-first upgrade failed this session.
    http_hosts: Mutex<HashSet<String>>,
    next_body: AtomicU32,
    stop: AtomicBool,
}

/// The network service.
pub struct NetService {
    shared: Arc<Shared>,
    events: Receiver<FromNet>,
}

impl NetService {
    /// Start a service. Cookies and HSTS entries are loaded from `store`; the cache lives
    /// in `cache_dir` (in memory when `None`). No thread starts before the first request.
    pub fn new(
        config: NetConfig,
        mut store: Box<dyn NetStore>,
        cache_dir: Option<PathBuf>,
    ) -> NetService {
        let now = now_secs();
        let mut jar = CookieJar::from_stored(store.load_cookies(), now);
        let dropped = jar.take_changes();
        if !dropped.is_empty() {
            store.save_cookie_changes(&dropped);
        }
        let hsts = HstsStore::from_entries(store.load_hsts(), now);
        let client = Client::new()
            .user_agent(config.user_agent.clone())
            .limits(config.limits)
            .timeout(config.timeout)
            .max_redirects(0);
        let (tx, rx) = channel();
        let cache = HttpCache::new(config.cache, cache_dir);
        NetService {
            shared: Arc::new(Shared {
                config,
                client,
                sched: Mutex::new(Scheduler::default()),
                wake: Condvar::new(),
                events: tx,
                jar: Mutex::new(jar),
                hsts: Mutex::new(hsts),
                cache: Mutex::new(cache),
                store: Mutex::new(store),
                http_hosts: Mutex::new(HashSet::new()),
                next_body: AtomicU32::new(1),
                stop: AtomicBool::new(false),
            }),
            events: rx,
        }
    }

    /// Queue a request. Its events arrive on [`events`](Self::events).
    pub fn submit(&self, req: FetchRequest) -> Result<ReqId, NetRefused> {
        req.validate()?;
        let id = req.id;
        let host = req.url.host_str().unwrap_or_default().to_ascii_lowercase();
        let mut s = lock(&self.shared.sched);
        if s.tickets.contains_key(&id) {
            return Err(NetRefused::DuplicateId);
        }
        if s.queue.len() >= self.shared.config.max_queued {
            return Err(NetRefused::QueueFull);
        }
        let ticket = Arc::new(Ticket {
            finished: Mutex::new(false),
        });
        s.tickets.insert(id, ticket.clone());
        s.seq += 1;
        let job = Job {
            seq: s.seq,
            req,
            host,
            ticket,
        };
        // Keep the queue ordered by (priority, arrival).
        let key = (job.req.priority(), job.seq);
        let pos = s
            .queue
            .iter()
            .position(|j| (j.req.priority(), j.seq) > key)
            .unwrap_or(s.queue.len());
        s.queue.insert(pos, job);
        // Start a thread unless enough idle workers are waiting for the queued jobs.
        if s.queue.len() > s.idle && s.threads < self.shared.config.max_total.max(1) {
            s.threads += 1;
            let shared = self.shared.clone();
            let spawned = thread::Builder::new()
                .name("resincore-net".into())
                .stack_size(self.shared.config.worker_stack)
                .spawn(move || worker(&shared));
            if spawned.is_err() {
                s.threads -= 1;
            }
        }
        drop(s);
        self.shared.wake.notify_all();
        Ok(id)
    }

    /// Handle one message of the IPC contract.
    pub fn handle(&self, msg: ToNet) -> Result<(), NetRefused> {
        match msg {
            ToNet::Cancel(id) => {
                self.cancel(id);
                Ok(())
            }
            ToNet::ClearData { kind, since } => {
                self.clear_data(kind, since);
                Ok(())
            }
            ToNet::SetDocumentCookie { url, value } => {
                let url = Url::parse(url.as_str()).map_err(|_| NetRefused::BadUrl)?;
                if !matches!(url.scheme(), "http" | "https") {
                    return Err(NetRefused::BadUrl);
                }
                let changes = {
                    let mut jar = lock(&self.shared.jar);
                    let _ = jar.set_from_script(&url, value.as_str(), now_secs());
                    jar.take_changes()
                };
                if !changes.is_empty() {
                    lock(&self.shared.store).save_cookie_changes(&changes);
                }
                Ok(())
            }
            fetch @ ToNet::Fetch { .. } => {
                let req = FetchRequest::from_ipc(fetch).ok_or(NetRefused::BadUrl)??;
                self.submit(req).map(|_| ())
            }
        }
    }

    /// Cancel a request: `Failed(Cancelled)` is sent now (unless it already finished) and
    /// nothing else for it afterwards.
    pub fn cancel(&self, id: ReqId) {
        let ticket = {
            let mut s = lock(&self.shared.sched);
            if let Some(i) = s.queue.iter().position(|j| j.req.id == id) {
                s.queue.remove(i);
            }
            s.tickets.remove(&id)
        };
        if let Some(t) = ticket {
            let mut finished = lock(&t.finished);
            if !*finished {
                *finished = true;
                let _ = self.shared.events.send(FromNet::Failed {
                    req: id,
                    error: NetError::Cancelled,
                });
            }
        }
    }

    /// The event channel.
    pub fn events(&self) -> &Receiver<NetEvent> {
        &self.events
    }

    /// Remove stored data of `kind` changed at or after `since` (Unix seconds; 0 = all).
    pub fn clear_data(&self, kind: DataKind, since: u64) {
        let now = now_secs();
        match kind {
            DataKind::Cookies => {
                let changes = {
                    let mut jar = lock(&self.shared.jar);
                    jar.clear_since(since);
                    jar.take_changes()
                };
                if !changes.is_empty() {
                    lock(&self.shared.store).save_cookie_changes(&changes);
                }
            }
            DataKind::Hsts => {
                let removed = lock(&self.shared.hsts).clear_since(since, now);
                let mut store = lock(&self.shared.store);
                for e in &removed {
                    store.save_hsts(e);
                }
            }
            DataKind::Cache => {
                let mut cache = lock(&self.shared.cache);
                cache.clear_since(since);
                cache.flush();
            }
        }
    }

    /// Write the cache index now (it is also written after each stored response and when
    /// the service is dropped).
    pub fn flush(&self) {
        lock(&self.shared.cache).flush();
    }

    /// Whether `host` (a domain) is a known HSTS host now.
    pub fn is_hsts_host(&self, host: &str) -> bool {
        Url::parse(&format!("https://{host}/"))
            .ok()
            .and_then(|u| u.host().cloned())
            .is_some_and(|h| lock(&self.shared.hsts).is_hsts_host(&h, now_secs()))
    }
}

impl Drop for NetService {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        lock(&self.shared.sched).stopping = true;
        lock(&self.shared.cache).flush();
        self.shared.wake.notify_all();
    }
}

/// Take the next job a worker may run, or `None` when the service stops.
fn next_job(shared: &Shared) -> Option<Job> {
    let mut s = lock(&shared.sched);
    loop {
        if s.stopping {
            return None;
        }
        let max_host = shared.config.max_per_host.max(1);
        let max_total = shared.config.max_total.max(1);
        if s.active < max_total {
            let pos = s
                .queue
                .iter()
                .position(|j| s.active_per_host.get(&j.host).copied().unwrap_or(0) < max_host);
            if let Some(job) = pos.and_then(|i| s.queue.remove(i)) {
                s.active += 1;
                *s.active_per_host.entry(job.host.clone()).or_default() += 1;
                return Some(job);
            }
        }
        s.idle += 1;
        s = shared.wake.wait(s).unwrap_or_else(|e| e.into_inner());
        s.idle -= 1;
    }
}

fn worker(shared: &Arc<Shared>) {
    while let Some(job) = next_job(shared) {
        let id = job.req.id;
        let mut out = Emitter {
            shared,
            ticket: job.ticket.clone(),
        };
        run(shared, job.req, &mut out);
        {
            let mut s = lock(&shared.sched);
            s.active -= 1;
            if let Some(n) = s.active_per_host.get_mut(&job.host) {
                *n -= 1;
                if *n == 0 {
                    s.active_per_host.remove(&job.host);
                }
            }
            if s.tickets
                .get(&id)
                .is_some_and(|t| Arc::ptr_eq(t, &job.ticket))
            {
                s.tickets.remove(&id);
            }
        }
        shared.wake.notify_all();
    }
}

/// Sends a request's final events, unless it was cancelled.
struct Emitter<'a> {
    shared: &'a Shared,
    ticket: Arc<Ticket>,
}

impl Emitter<'_> {
    fn cancelled(&self) -> bool {
        *lock(&self.ticket.finished) || self.shared.stop.load(Ordering::SeqCst)
    }

    /// Send `events` as the request's final events.
    fn finish(&mut self, events: Vec<FromNet>) {
        let mut finished = lock(&self.ticket.finished);
        if *finished {
            return;
        }
        *finished = true;
        for e in events {
            let _ = self.shared.events.send(e);
        }
    }

    fn fail(&mut self, req: ReqId, error: NetError) {
        self.finish(vec![FromNet::Failed { req, error }]);
    }
}

/// Map a client error to the IPC error.
fn net_error(e: &Error) -> NetError {
    match e {
        Error::Dns(_) => NetError::Dns,
        Error::Connect(io) if is_timeout(io) => NetError::Timeout,
        Error::Connect(_) => NetError::Connect,
        Error::Tls(_) => NetError::Tls,
        Error::Io(io) => match io.get_ref().and_then(|i| i.downcast_ref::<rustls::Error>()) {
            Some(rustls::Error::InvalidCertificate(_)) => NetError::Certificate,
            Some(_) => NetError::Tls,
            None if is_timeout(io) => NetError::Timeout,
            None => NetError::Connect,
        },
        Error::BodyTooLarge | Error::DecompressionLimit => NetError::TooLarge,
        Error::InsecureScheme | Error::HostNotAllowed(_) | Error::UnsupportedScheme(_) => {
            NetError::Blocked
        }
        Error::InvalidHeader => NetError::Blocked,
        _ => NetError::Protocol,
    }
}

fn is_timeout(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    )
}

/// Whether an HTTPS-first attempt that failed this way falls back to `http:`.
fn falls_back(e: NetError) -> bool {
    matches!(
        e,
        NetError::Dns
            | NetError::Connect
            | NetError::Tls
            | NetError::Certificate
            | NetError::Timeout
    )
}

/// Whether a request to `url` is same-site for cookies, and its partition key.
fn cookie_context(req: &FetchRequest, url: &Url, top: Option<&str>) -> (bool, Option<String>) {
    let site = resincore_url::site(url);
    let same_top = match (&req.top_level_site, req.destination) {
        // A document's top-level site is its own.
        (_, Destination::Document | Destination::Download) => true,
        (Some(t), _) => site.as_ref() == Some(t),
        (None, _) => true,
    };
    let same_initiator = req
        .initiator_site
        .as_ref()
        .is_none_or(|i| site.as_ref() == Some(i));
    let partition = if same_top {
        None
    } else {
        top.map(str::to_owned)
    };
    (same_top && same_initiator, partition)
}

fn method_of(m: NetMethod) -> Method {
    match m {
        NetMethod::Get => Method::Get,
        NetMethod::Head => Method::Head,
        NetMethod::Post => Method::Post,
        NetMethod::Put => Method::Put,
        NetMethod::Delete => Method::Delete,
        NetMethod::Patch => Method::Patch,
        NetMethod::Options => Method::Options,
    }
}

/// Response headers forwarded to the browser: no `Set-Cookie`; no framing headers when the
/// body was decoded; at most [`MAX_HEADERS`], each within the IPC bounds.
fn filter_headers(headers: &Headers, decoded: bool) -> BoundedVec<Header, MAX_HEADERS> {
    let mut out = BoundedVec::default();
    for (n, v) in headers.iter() {
        let lower = n.to_ascii_lowercase();
        if matches!(lower.as_str(), "set-cookie" | "set-cookie2")
            || (decoded && matches!(lower.as_str(), "content-encoding" | "content-length"))
        {
            continue;
        }
        let (Some(n), Some(v)) = (BoundedString::new(n), BoundedString::new(v)) else {
            continue;
        };
        if out.push((n, v)).is_err() {
            break;
        }
    }
    out
}

/// The headers a cache entry keeps for a body that was content-decoded.
fn decoded_headers(headers: &Headers) -> Headers {
    let mut out = Headers::new();
    for (n, v) in headers.iter() {
        if !n.eq_ignore_ascii_case("content-encoding") && !n.eq_ignore_ascii_case("content-length")
        {
            out.push_unchecked(n.to_owned(), v.to_owned());
        }
    }
    out
}

struct Final {
    url: Url,
    status: u16,
    headers: Headers,
    body: Vec<u8>,
    decoded: bool,
}

/// Run one request to completion and send its events.
fn run(shared: &Shared, req: FetchRequest, out: &mut Emitter<'_>) {
    let id = req.id;
    match fetch(shared, &req, out) {
        Ok(Some(f)) => {
            let events = response_events(shared, &req, f);
            out.finish(events);
        }
        Ok(None) => {} // cancelled
        Err(e) => out.fail(id, e),
    }
}

/// Follow the request through HSTS, HTTPS-first, cache, cookies and redirects.
fn fetch(
    shared: &Shared,
    req: &FetchRequest,
    out: &Emitter<'_>,
) -> Result<Option<Final>, NetError> {
    let cfg = &shared.config;
    let mut url = req.url.clone();
    let mut method = req.method;
    let mut body = req.body.clone();
    let mut hops = 0u8;
    loop {
        if out.cancelled() {
            return Ok(None);
        }
        let now = now_secs();
        // HSTS (always) or HTTPS-first (documents only, may fall back).
        let mut upgraded_by_https_first = false;
        if url.scheme() == "http" {
            let host = url.host().cloned();
            let hsts = host
                .as_ref()
                .is_some_and(|h| lock(&shared.hsts).is_hsts_host(h, now));
            if hsts {
                url = upgrade_to_https(&url);
            } else if cfg.https_first
                && req.destination == Destination::Document
                && matches!(method, NetMethod::Get | NetMethod::Head)
                && !lock(&shared.http_hosts).contains(url.host_str().unwrap_or_default())
            {
                upgraded_by_https_first = true;
            }
        }
        let attempt_url = if upgraded_by_https_first {
            upgrade_to_https(&url)
        } else {
            url.clone()
        };
        let (response, used_url, request_time) =
            match exchange(shared, req, &attempt_url, method, body.as_deref(), now)? {
                Exchange::Done(r, t) => (r, attempt_url, t),
                Exchange::Cached(f) => return Ok(Some(f)),
                Exchange::Failed(e) if upgraded_by_https_first && falls_back(e) => {
                    lock(&shared.http_hosts).insert(url.host_str().unwrap_or_default().to_owned());
                    continue; // same hop, now without the upgrade
                }
                Exchange::Failed(e) => return Err(e),
            };
        url = used_url;
        let response_time = now_secs();
        process_response_headers(shared, req, &url, &response.headers, response_time);

        let redirect = matches!(response.status, 301 | 302 | 303 | 307 | 308)
            && response.headers.contains("location");
        if redirect {
            if hops >= cfg.max_redirects {
                return Err(NetError::Protocol);
            }
            hops += 1;
            let location = response.headers.get("location").unwrap_or_default();
            let next = url.join(location).map_err(|_| NetError::Protocol)?;
            if !matches!(next.scheme(), "http" | "https") {
                return Err(NetError::Blocked);
            }
            let to_get = (response.status == 303 && method != NetMethod::Head)
                || (matches!(response.status, 301 | 302) && method == NetMethod::Post);
            if to_get {
                method = NetMethod::Get;
                body = None;
            }
            url = next;
            continue;
        }
        let cacheable = method == NetMethod::Get && req.destination != Destination::Download;
        let key = cache_key(req, &url);
        if cacheable && response.status == 304 {
            let refreshed = lock(&shared.cache).freshen(
                &key,
                &req.headers,
                request_time,
                response_time,
                &response.headers,
            );
            if let Some(c) = refreshed {
                return Ok(Some(Final {
                    url,
                    status: c.status,
                    headers: c.headers,
                    body: c.body,
                    decoded: false,
                }));
            }
        }
        if !matches!(
            method,
            NetMethod::Get | NetMethod::Head | NetMethod::Options
        ) {
            lock(&shared.cache).remove(&key); // RFC 9111 §4.4
        }
        if cacheable {
            let stored_headers = if response.content_decoded {
                decoded_headers(&response.headers)
            } else {
                response.headers.clone()
            };
            let mut cache = lock(&shared.cache);
            if cache.store(
                &key,
                &req.headers,
                request_time,
                response_time,
                response.status,
                &stored_headers,
                &response.body,
            ) {
                cache.flush_if_due();
            }
        }
        return Ok(Some(Final {
            url,
            status: response.status,
            headers: response.headers,
            body: response.body,
            decoded: response.content_decoded,
        }));
    }
}

fn cache_key(req: &FetchRequest, url: &Url) -> CacheKey {
    let partition = match (req.destination, &req.top_level_site) {
        (Destination::Document | Destination::Download, _) | (_, None) => resincore_url::site(url)
            .map(|s| s.to_string())
            .unwrap_or_default(),
        (_, Some(t)) => t.to_string(),
    };
    CacheKey {
        partition,
        url: url.as_str_without_fragment().to_owned(),
    }
}

enum Exchange {
    Done(crate::Response, u64),
    Cached(Final),
    Failed(NetError),
}

/// One hop: cache lookup, cookies, the request itself.
fn exchange(
    shared: &Shared,
    req: &FetchRequest,
    url: &Url,
    method: NetMethod,
    body: Option<&[u8]>,
    now: u64,
) -> Result<Exchange, NetError> {
    let mut request = Request::new(method_of(method), url.clone());
    for (n, v) in req.headers.iter() {
        if DROPPED_HEADERS.iter().any(|d| d.eq_ignore_ascii_case(n)) {
            continue;
        }
        request = request.header(n, v).map_err(|_| NetError::Blocked)?;
    }
    if let Some(b) = body {
        request = request.body(b.to_vec());
    }
    // Cache.
    if method == NetMethod::Get && req.destination != Destination::Download {
        let key = cache_key(req, url);
        let lookup = lock(&shared.cache).lookup(&key, &req.headers, now);
        match lookup {
            Lookup::Fresh(c) => {
                return Ok(Exchange::Cached(Final {
                    url: url.clone(),
                    status: c.status,
                    headers: c.headers,
                    body: c.body,
                    decoded: false,
                }));
            }
            Lookup::Stale(conditional) => {
                let has_conditional = req.headers.contains("if-none-match")
                    || req.headers.contains("if-modified-since");
                if !has_conditional {
                    for (n, v) in conditional {
                        request = request.header(&n, &v).map_err(|_| NetError::Blocked)?;
                    }
                }
            }
            Lookup::Miss => {}
        }
    }
    // Cookies.
    if let Some(cookie) = cookies_for(shared, req, url, method, now) {
        request = request
            .header("Cookie", &cookie)
            .map_err(|_| NetError::Blocked)?;
    }
    let request_time = now;
    match shared.client.send(request) {
        Ok(r) => Ok(Exchange::Done(r, request_time)),
        Err(e) => Ok(Exchange::Failed(net_error(&e))),
    }
}

fn credentials_allow(req: &FetchRequest, same_site: bool) -> bool {
    match req.credentials {
        Credentials::Omit => false,
        Credentials::SameOrigin => same_site,
        Credentials::Include => true,
    }
}

fn cookies_for(
    shared: &Shared,
    req: &FetchRequest,
    url: &Url,
    method: NetMethod,
    now: u64,
) -> Option<String> {
    let top = req.top_level_site.as_ref().map(Site::to_string);
    let (same_site, partition) = cookie_context(req, url, top.as_deref());
    if !credentials_allow(req, same_site) {
        return None;
    }
    let ctx = CookieContext {
        url,
        same_site,
        top_level_navigation: req.destination == Destination::Document,
        safe_method: matches!(method, NetMethod::Get | NetMethod::Head),
        partition: partition.as_deref(),
    };
    lock(&shared.jar).cookie_header(&ctx, now)
}

/// `Set-Cookie` and `Strict-Transport-Security` of one response (every hop).
fn process_response_headers(
    shared: &Shared,
    req: &FetchRequest,
    url: &Url,
    headers: &Headers,
    now: u64,
) {
    // HSTS: the first header only, and only over HTTPS. A response over HTTPS exists only if
    // the certificate verified (there is no way to skip verification in this service).
    if url.scheme() == "https" {
        if let (Some(value), Some(host)) = (headers.get("strict-transport-security"), url.host()) {
            let change = lock(&shared.hsts).process_header(host, value, true, now);
            if let Some(entry) = change {
                lock(&shared.store).save_hsts(&entry);
            }
        }
    }
    let top = req.top_level_site.as_ref().map(Site::to_string);
    let (same_site, partition) = cookie_context(req, url, top.as_deref());
    if !credentials_allow(req, same_site) || !headers.contains("set-cookie") {
        return;
    }
    let ctx = CookieContext {
        url,
        same_site,
        top_level_navigation: req.destination == Destination::Document,
        safe_method: matches!(req.method, NetMethod::Get | NetMethod::Head),
        partition: partition.as_deref(),
    };
    let changes = {
        let mut jar = lock(&shared.jar);
        for value in headers.get_all("set-cookie") {
            let _ = jar.set_from_header(&ctx, value, now);
        }
        jar.take_changes()
    };
    if !changes.is_empty() {
        lock(&shared.store).save_cookie_changes(&changes);
    }
}

/// `Response`, body chunks (and download progress), `BodyEnd`.
fn response_events(shared: &Shared, req: &FetchRequest, f: Final) -> Vec<FromNet> {
    let id = req.id;
    let Some(url) = IpcUrl::new(f.url.as_str()) else {
        return vec![FromNet::Failed {
            req: id,
            error: NetError::TooLarge,
        }];
    };
    let blocked =
        orb::check(req.destination, f.status, &f.headers, &f.body) == orb::OrbDecision::Block;
    let body = if blocked || req.method == NetMethod::Head {
        Vec::new()
    } else {
        f.body
    };
    let body_id = BodyId(shared.next_body.fetch_add(1, Ordering::Relaxed));
    let mut events = Vec::new();
    if req.destination == Destination::Document {
        // Before the response (design §16.5): only sites without cookies share a renderer
        // process. Asked as for a top-level `GET` of the final URL, after the response's own
        // `Set-Cookie` was stored.
        let has_cookies = cookies_for(shared, req, &f.url, NetMethod::Get, now_secs()).is_some();
        events.push(FromNet::SiteCookies {
            req: id,
            has_cookies,
        });
        let script = lock(&shared.jar).script_cookies(&f.url, now_secs());
        events.push(FromNet::DocumentCookies {
            req: id,
            cookies: BoundedString::truncated(&script),
        });
    }
    events.push(FromNet::Response {
        req: id,
        url,
        status: f.status,
        headers: filter_headers(&f.headers, f.decoded),
        body: body_id,
        orb_blocked: blocked,
    });
    let total = body.len() as u64;
    let mut received = 0u64;
    for chunk in body.chunks(resincore_ipc::MAX_INLINE_BYTES) {
        let Some(bytes) = BoundedVec::new(chunk.to_vec()) else {
            break;
        };
        events.push(FromNet::BodyChunk {
            body: body_id,
            bytes: Bytes::Inline(bytes),
        });
        received += chunk.len() as u64;
        if req.destination == Destination::Download {
            events.push(FromNet::DownloadProgress {
                req: id,
                received,
                total: Some(total),
            });
        }
    }
    events.push(FromNet::BodyEnd { body: body_id });
    events
}
