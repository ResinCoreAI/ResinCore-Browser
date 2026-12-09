//! Trusted-side state machines (phase-3 design §12.3, ARCHITECTURE §4.3). The browser calls
//! [`RendererChannelState::accept`] on every message from a renderer before acting on it; an
//! error means the renderer is killed (wave B) or its tab shows the crash page (wave A).
//!
//! The state machine has to know what the browser sent, so the browser also calls
//! [`RendererChannelState::note_sent`] for every [`ToRenderer`] it sends, before sending it.
//! What is checked:
//!
//! 1. **Order:** nothing before the browser's `Hello`; then only `Ready`, whose build id must
//!    equal the one in `Hello` (§12.2); `Ready` once. A commit only for a navigation the browser
//!    sent and the renderer has not committed; a title only after a commit; `SelectionText` only
//!    in answer to `Copy`/`Cut`; `FindResult` only after a `Find`.
//! 2. **Ownership:** a `Frame` names only tiles granted on this channel, each one not already in
//!    a frame the browser has not released (§4.4), on the 256 px grid; a shared region in
//!    `SelectionText` is not one of the channel's tile buffers. Request ids are the renderer's,
//!    but one may not be reused while it is pending.
//! 3. **Site lock:** the committed URL must be inside the site the renderer is locked to and must
//!    be the URL the browser approved for that navigation (fragment ignored).
//! 4. **Quotas:** pending requests, shared-region sizes, and (opt-in) messages per window.
//!
//! [`NetChannelState`] does the same for the network interface: responses only for fetches the
//! browser started, body chunks only for open bodies, download progress only for downloads.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

use crate::codec::DecodeError;
use crate::net::{Destination, FromNet, MAX_SHARED_CHUNK, ToNet};
use crate::renderer::{
    Bytes, FromRenderer, MAX_SELECTION, MAX_STORAGE_SNAPSHOT, MAX_TILES, ToRenderer,
};
use crate::transport::{Frame, FrameRef};
use crate::types::{BodyId, BuildId, EditCommand, NavId, NavMethod, ReqId, ShmId, TileId};

/// Why a message from a renderer was rejected. Never repaired: the renderer is treated as
/// compromised.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum BadMessage {
    /// The bytes did not decode.
    Decode(crate::codec::DecodeError),
    /// The message is not allowed in the channel's current state (for example a commit for a
    /// navigation the browser never sent).
    WrongState(&'static str),
    /// The message names a resource the channel does not own (tile, request, body).
    NotOwned(&'static str),
    /// The message reaches outside the renderer's site lock.
    SiteLock,
    /// A quota was exceeded (message rate, pending requests, shared memory).
    Quota(&'static str),
}

impl fmt::Display for BadMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Decode(e) => write!(f, "undecodable message: {e}"),
            Self::WrongState(w) => write!(f, "message not allowed now: {w}"),
            Self::NotOwned(w) => write!(f, "resource not owned by this renderer: {w}"),
            Self::SiteLock => f.write_str("outside the renderer's site lock"),
            Self::Quota(w) => write!(f, "quota exceeded: {w}"),
        }
    }
}

impl std::error::Error for BadMessage {}

impl From<DecodeError> for BadMessage {
    fn from(e: DecodeError) -> Self {
        BadMessage::Decode(e)
    }
}

/// The reason in [`BadMessage::WrongState`] when `Ready` carries another build id (§12.2).
pub const BUILD_MISMATCH: &str = "build id differs from the browser's";

/// Default limit on subresource requests a renderer may have pending.
pub const MAX_PENDING_REQUESTS: usize = 256;
/// Navigations the browser may have sent that the renderer has not committed yet; sending
/// more forgets the oldest (it can no longer commit).
pub const MAX_PENDING_NAVIGATIONS: usize = 16;
/// Document bodies the browser may stream to one renderer at once.
pub const MAX_OPEN_BODIES: usize = 16;
/// Fetches the browser may have pending on the network channel.
pub const MAX_PENDING_FETCHES: usize = 1024;
/// Tile edge in CSS px (design §4.4); tile positions are multiples of it.
pub const TILE_SIZE: i32 = 256;

/// The browser tried to send a message that breaks the protocol (a browser bug, not a bad
/// renderer). The message must not be sent; the channel state is unchanged.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SendRefused(pub &'static str);

impl fmt::Display for SendRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "message refused by the channel state: {}", self.0)
    }
}

impl std::error::Error for SendRefused {}

/// Quotas of a renderer channel.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RendererLimits {
    /// Subresource requests pending at once.
    pub max_pending_requests: usize,
    /// Messages accepted between two calls of [`RendererChannelState::begin_window`]; `None`
    /// turns the rate limit off. Off by default: only a browser that calls `begin_window` on a
    /// timer may turn it on.
    pub max_messages_per_window: Option<u32>,
}

impl Default for RendererLimits {
    fn default() -> Self {
        RendererLimits {
            max_pending_requests: MAX_PENDING_REQUESTS,
            max_messages_per_window: None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Phase {
    /// Nothing sent yet.
    #[default]
    Start,
    /// `Hello` sent with this build id; waiting for `Ready`.
    HelloSent(BuildId),
    /// Handshake done.
    Ready,
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct PendingNav {
    nav: NavId,
    url: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Tile {
    id: TileId,
    shm: ShmId,
    /// Named in a `Frame` and not yet released by the browser: the renderer may not touch it.
    in_frame: bool,
}

/// Browser-side view of one renderer channel.
#[derive(Clone, Debug, Default)]
pub struct RendererChannelState {
    phase: Phase,
    shutdown_sent: bool,
    site: Option<String>,
    navs: VecDeque<PendingNav>,
    committed: bool,
    tiles: Vec<Tile>,
    requests: BTreeSet<ReqId>,
    bodies: BTreeSet<BodyId>,
    pending_copies: u32,
    find_sent: bool,
    limits: RendererLimits,
    window_messages: u32,
}

impl RendererChannelState {
    /// A channel on which nothing has been sent yet, with the default limits.
    pub fn new() -> Self {
        Self::default()
    }

    /// A channel with other quotas.
    pub fn with_limits(limits: RendererLimits) -> Self {
        RendererChannelState {
            limits,
            ..Self::default()
        }
    }

    /// Whether the handshake finished (a matching `Ready` was accepted).
    pub fn is_ready(&self) -> bool {
        self.phase == Phase::Ready
    }

    /// The site this renderer is locked to, if any.
    pub fn site(&self) -> Option<&str> {
        self.site.as_deref()
    }

    /// The shared region behind a tile granted on this channel.
    pub fn tile_shm(&self, tile: TileId) -> Option<ShmId> {
        self.tiles.iter().find(|t| t.id == tile).map(|t| t.shm)
    }

    /// Number of tiles granted on this channel.
    pub fn granted_tiles(&self) -> usize {
        self.tiles.len()
    }

    /// Whether the request is pending (asked for and not yet answered).
    pub fn is_request_pending(&self, req: ReqId) -> bool {
        self.requests.contains(&req)
    }

    /// Number of pending subresource requests.
    pub fn pending_requests(&self) -> usize {
        self.requests.len()
    }

    /// Starts a new rate window (see [`RendererLimits::max_messages_per_window`]).
    pub fn begin_window(&mut self) {
        self.window_messages = 0;
    }

    /// Locks a spare renderer (one whose `Hello` had no site) to `site`
    /// (`scheme://registrable-domain`). Locking again to the same site is a no-op; to another
    /// site, refused.
    pub fn lock_to_site(&mut self, site: &str) -> Result<(), SendRefused> {
        match &self.site {
            Some(s) if s == site => Ok(()),
            Some(_) => Err(SendRefused("renderer is already locked to another site")),
            None => {
                self.site = Some(site.to_owned());
                Ok(())
            }
        }
    }

    /// Records `msg`, which the browser is about to send. Call before every send; on error do
    /// not send it.
    pub fn note_sent(&mut self, msg: &ToRenderer) -> Result<(), SendRefused> {
        if self.shutdown_sent {
            return Err(SendRefused("message after Shutdown"));
        }
        match (self.phase, msg) {
            (Phase::Start, ToRenderer::Hello { build, site, .. }) => {
                self.phase = Phase::HelloSent(*build);
                self.site = site.as_ref().map(|s| s.as_str().to_owned());
                return Ok(());
            }
            (Phase::Start, _) => return Err(SendRefused("message before Hello")),
            (_, ToRenderer::Hello { .. }) => return Err(SendRefused("second Hello")),
            _ => {}
        }
        match msg {
            ToRenderer::Hello { .. } => {}
            ToRenderer::GrantTiles(list) => {
                let list = list.as_slice();
                if self.tiles.len() + list.len() > MAX_TILES {
                    return Err(SendRefused("more than MAX_TILES tiles granted"));
                }
                for (i, (tile, shm)) in list.iter().enumerate() {
                    let earlier = list.get(..i).unwrap_or_default();
                    if self.tiles.iter().any(|t| t.id == *tile || t.shm == *shm)
                        || earlier.iter().any(|(t, s)| t == tile || s == shm)
                    {
                        return Err(SendRefused("tile or region granted twice"));
                    }
                }
                self.tiles.extend(list.iter().map(|&(id, shm)| Tile {
                    id,
                    shm,
                    in_frame: false,
                }));
            }
            ToRenderer::TilesReleased(list) => {
                let list = list.as_slice();
                for (i, id) in list.iter().enumerate() {
                    let held = self.tiles.iter().any(|t| t.id == *id && t.in_frame);
                    if !held || list.get(..i).unwrap_or_default().contains(id) {
                        return Err(SendRefused("released a tile that is not in a frame"));
                    }
                }
                for t in &mut self.tiles {
                    if list.contains(&t.id) {
                        t.in_frame = false;
                    }
                }
            }
            ToRenderer::Navigate { nav, meta, body } => {
                if self.navs.iter().any(|p| p.nav == *nav) {
                    return Err(SendRefused("navigation id already pending"));
                }
                if self.bodies.contains(body) {
                    return Err(SendRefused("body id already open"));
                }
                if self.bodies.len() >= MAX_OPEN_BODIES {
                    return Err(SendRefused("too many open bodies"));
                }
                if let Some(site) = &self.site
                    && !url_in_site(meta.url.as_str(), site)
                {
                    return Err(SendRefused("navigation outside the site lock"));
                }
                if self.navs.len() >= MAX_PENDING_NAVIGATIONS {
                    self.navs.pop_front();
                }
                self.navs.push_back(PendingNav {
                    nav: *nav,
                    url: meta.url.as_str().to_owned(),
                });
                self.bodies.insert(*body);
            }
            ToRenderer::BodyChunk { body, .. } => {
                if !self.bodies.contains(body) {
                    return Err(SendRefused("chunk for a body that is not open"));
                }
            }
            ToRenderer::BodyEnd { body } => {
                if !self.bodies.remove(body) {
                    return Err(SendRefused("end of a body that is not open"));
                }
            }
            ToRenderer::ResourceData { req, .. } | ToRenderer::ResourceFailed { req, .. } => {
                if !self.requests.remove(req) {
                    return Err(SendRefused("answer to a request that is not pending"));
                }
            }
            ToRenderer::FetchHead { req, .. } => {
                if !self.requests.contains(req) {
                    return Err(SendRefused("fetch head for a request that is not pending"));
                }
            }
            ToRenderer::Storage { items, .. } => {
                if items.len() > MAX_STORAGE_SNAPSHOT as u64 {
                    return Err(SendRefused("storage snapshot too large"));
                }
            }
            ToRenderer::Edit(EditCommand::Copy | EditCommand::Cut) => {
                self.pending_copies = self.pending_copies.saturating_add(1);
            }
            ToRenderer::Find { .. } => self.find_sent = true,
            ToRenderer::Shutdown => self.shutdown_sent = true,
            ToRenderer::Edit(_)
            | ToRenderer::Resize { .. }
            | ToRenderer::Input(_)
            | ToRenderer::ScrollTo(_)
            | ToRenderer::SetLifecycle(_)
            | ToRenderer::ImeSetComposition { .. }
            | ToRenderer::ImeCommit(_)
            | ToRenderer::BeginFrame { .. }
            | ToRenderer::Wake
            | ToRenderer::Cookies(_)
            | ToRenderer::HistoryLength(_)
            | ToRenderer::ContentSecurityPolicy(_)
            | ToRenderer::ColorScheme { .. } => {}
        }
        Ok(())
    }

    /// Checks `msg` against the channel state and updates it. On error the renderer is bad and
    /// the channel must be closed; the state is then meaningless.
    pub fn accept(&mut self, msg: &FromRenderer) -> Result<(), BadMessage> {
        if let Some(limit) = self.limits.max_messages_per_window {
            self.window_messages = self.window_messages.saturating_add(1);
            if self.window_messages > limit {
                return Err(BadMessage::Quota("message rate"));
            }
        }
        match (self.phase, msg) {
            (Phase::Start, _) => {
                return Err(BadMessage::WrongState("message before the browser's Hello"));
            }
            (Phase::HelloSent(ours), FromRenderer::Ready { build }) => {
                if *build != ours {
                    return Err(BadMessage::WrongState(BUILD_MISMATCH));
                }
                self.phase = Phase::Ready;
                return Ok(());
            }
            (Phase::HelloSent(_), _) => return Err(BadMessage::WrongState("message before Ready")),
            (Phase::Ready, _) => {}
        }
        match msg {
            FromRenderer::Ready { .. } => Err(BadMessage::WrongState("second Ready")),
            FromRenderer::DidCommitNavigation { nav, url, .. } => {
                let Some(pos) = self.navs.iter().position(|p| p.nav == *nav) else {
                    return Err(BadMessage::WrongState(
                        "commit of a navigation that is not pending",
                    ));
                };
                if let Some(site) = &self.site
                    && !url_in_site(url.as_str(), site)
                {
                    return Err(BadMessage::SiteLock);
                }
                let approved = self.navs.get(pos).map(|p| p.url.as_str()).unwrap_or("");
                if without_fragment(approved) != without_fragment(url.as_str()) {
                    return Err(BadMessage::WrongState(
                        "committed URL is not the approved one",
                    ));
                }
                // Navigations sent before this one can no longer commit.
                self.navs.drain(..=pos);
                self.committed = true;
                Ok(())
            }
            FromRenderer::TitleChanged(_) => {
                if self.committed {
                    Ok(())
                } else {
                    Err(BadMessage::WrongState("title before any commit"))
                }
            }
            FromRenderer::Frame { tiles, .. } => {
                let tiles = tiles.as_slice();
                for (i, u) in tiles.iter().enumerate() {
                    let Some(t) = self.tiles.iter().find(|t| t.id == u.tile) else {
                        return Err(BadMessage::NotOwned("tile"));
                    };
                    let repeated = tiles
                        .get(..i)
                        .unwrap_or_default()
                        .iter()
                        .any(|e| e.tile == u.tile);
                    if t.in_frame || repeated {
                        return Err(BadMessage::WrongState("tile reused before TilesReleased"));
                    }
                    if u.x % TILE_SIZE != 0 || u.y % TILE_SIZE != 0 {
                        return Err(BadMessage::WrongState("tile position off the 256 px grid"));
                    }
                }
                for t in &mut self.tiles {
                    if tiles.iter().any(|u| u.tile == t.id) {
                        t.in_frame = true;
                    }
                }
                Ok(())
            }
            FromRenderer::RequestNavigation { method, body, .. } => {
                if *method == NavMethod::Get && body.is_some() {
                    return Err(BadMessage::WrongState("GET navigation with a body"));
                }
                Ok(())
            }
            FromRenderer::RequestResource { req, .. } | FromRenderer::Fetch { req, .. } => {
                if self.requests.contains(req) {
                    return Err(BadMessage::WrongState("request id reused while pending"));
                }
                if self.requests.len() >= self.limits.max_pending_requests {
                    return Err(BadMessage::Quota("pending requests"));
                }
                self.requests.insert(*req);
                Ok(())
            }
            FromRenderer::SelectionText(bytes) => {
                if self.pending_copies == 0 {
                    return Err(BadMessage::WrongState("selection text without Copy or Cut"));
                }
                if let Bytes::Shared { shm, len } = bytes {
                    if u64::from(*len) > MAX_SELECTION as u64 {
                        return Err(BadMessage::Quota("selection size"));
                    }
                    if self.tiles.iter().any(|t| t.shm == *shm) {
                        return Err(BadMessage::NotOwned("shared region is a tile buffer"));
                    }
                }
                self.pending_copies -= 1;
                Ok(())
            }
            FromRenderer::FindResult { matches, current } => {
                if !self.find_sent {
                    return Err(BadMessage::WrongState("find result without Find"));
                }
                if current > matches {
                    return Err(BadMessage::WrongState("find index past the match count"));
                }
                Ok(())
            }
            FromRenderer::CursorChanged(_)
            | FromRenderer::ImeCaret(_)
            | FromRenderer::FormState(_)
            | FromRenderer::SandboxStatus(_)
            | FromRenderer::Animating(_)
            | FromRenderer::WakeAfter(_)
            | FromRenderer::AbortFetch(_)
            | FromRenderer::SetCookie(_)
            | FromRenderer::StorageChanged { .. }
            | FromRenderer::UrlChanged { .. }
            | FromRenderer::HistoryGo(_) => Ok(()),
        }
    }

    /// Decodes `frame` as a [`FromRenderer`] and [`accept`](Self::accept)s it.
    pub fn accept_frame(&mut self, frame: &Frame) -> Result<FromRenderer, BadMessage> {
        let msg = frame.message::<FromRenderer>()?;
        self.accept(&msg)?;
        Ok(msg)
    }

    /// Parses `wire` as one whole frame, decodes it as a [`FromRenderer`] and
    /// [`accept`](Self::accept)s it.
    pub fn accept_wire(&mut self, wire: &[u8]) -> Result<FromRenderer, BadMessage> {
        let msg = FrameRef::parse(wire)?.message::<FromRenderer>()?;
        self.accept(&msg)?;
        Ok(msg)
    }

    /// Checks the state's own invariants (bounded tables, consistent tiles). For tests and fuzz
    /// targets.
    #[doc(hidden)]
    pub fn check_invariants(&self) -> Result<(), &'static str> {
        if self.tiles.len() > MAX_TILES {
            return Err("too many tiles");
        }
        for (i, t) in self.tiles.iter().enumerate() {
            if self
                .tiles
                .iter()
                .skip(i + 1)
                .any(|u| u.id == t.id || u.shm == t.shm)
            {
                return Err("duplicate tile");
            }
        }
        if self.requests.len() > self.limits.max_pending_requests {
            return Err("too many pending requests");
        }
        if self.navs.len() > MAX_PENDING_NAVIGATIONS || self.bodies.len() > MAX_OPEN_BODIES {
            return Err("too many navigations or bodies");
        }
        if self.phase == Phase::Start
            && (self.committed || !self.navs.is_empty() || !self.tiles.is_empty())
        {
            return Err("channel state before Hello");
        }
        if self.committed && self.phase != Phase::Ready {
            return Err("commit before Ready");
        }
        Ok(())
    }
}

/// `url` without its fragment.
fn without_fragment(url: &str) -> &str {
    url.split_once('#').map_or(url, |(u, _)| u)
}

/// Scheme and host of an absolute hierarchical URL, or `None` for anything this conservative
/// reader does not fully understand (userinfo, percent-encoded or non-ASCII hosts, backslashes,
/// whitespace or control characters anywhere). Callers fail closed on `None`.
fn scheme_and_host(url: &str) -> Option<(&str, &str)> {
    if url.bytes().any(|b| b <= b' ' || b == 0x7F) {
        return None;
    }
    let (scheme, rest) = url.split_once("://")?;
    let mut sb = scheme.bytes();
    if !sb.next()?.is_ascii_alphabetic()
        || !sb.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        return None;
    }
    let end = rest.find(['/', '?', '#', '\\']).unwrap_or(rest.len());
    let authority = rest.get(..end)?;
    let (host, port) = if authority.starts_with('[') {
        let close = authority.find(']')?;
        let host = authority.get(..=close)?;
        let inner = host.get(1..close)?;
        if inner.is_empty()
            || !inner
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        {
            return None;
        }
        let after = authority.get(close + 1..)?;
        let port = match after.strip_prefix(':') {
            Some(p) => Some(p),
            None if after.is_empty() => None,
            None => return None,
        };
        (host, port)
    } else {
        match authority.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        }
    };
    if let Some(p) = port
        && (p.is_empty() || p.len() > 5 || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    if !host.starts_with('[')
        && (host.starts_with('.')
            || host.contains("..")
            || !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.'))
    {
        return None;
    }
    Some((scheme, host))
}

/// Whether `url` lies inside `site` (`scheme://registrable-domain`, as the browser computed it):
/// same scheme (ASCII case-insensitive) and a host equal to the site's domain or a subdomain of
/// it. Ports are ignored, as for sites. IP-literal and empty hosts (e.g. `file://`) match only
/// exactly. Fails closed: any URL or site the conservative reader cannot parse does not match.
pub fn url_in_site(url: &str, site: &str) -> bool {
    let (Some((us, uh)), Some((ss, sh))) = (scheme_and_host(url), scheme_and_host(site)) else {
        return false;
    };
    if !us.eq_ignore_ascii_case(ss) {
        return false;
    }
    if uh.eq_ignore_ascii_case(sh) {
        return true;
    }
    if sh.is_empty() || sh.starts_with('[') || uh.len() <= sh.len() {
        return false;
    }
    let split = uh.len() - sh.len();
    match (uh.get(..split), uh.get(split..)) {
        (Some(prefix), Some(tail)) => prefix.ends_with('.') && tail.eq_ignore_ascii_case(sh),
        _ => false,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct PendingFetch {
    destination: Destination,
    /// The body stream, once `Response` arrived.
    body: Option<BodyId>,
    cancelled: bool,
    received: u64,
}

/// Browser-side view of the network channel: checks every [`FromNet`] against the fetches the
/// browser started. Call [`note_sent`](Self::note_sent) before every [`ToNet`] send and
/// [`accept`](Self::accept) on every received message.
///
/// A fetch stays pending until its terminal message (`BodyEnd` after a `Response`, or `Failed`)
/// even after `Cancel`: the network may already have sent messages for it.
#[derive(Clone, Debug, Default)]
pub struct NetChannelState {
    fetches: BTreeMap<ReqId, PendingFetch>,
    bodies: BTreeMap<BodyId, ReqId>,
}

impl NetChannelState {
    /// A channel with no fetch started.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of fetches without a terminal message yet.
    pub fn pending(&self) -> usize {
        self.fetches.len()
    }

    /// Whether `req` is pending.
    pub fn is_pending(&self, req: ReqId) -> bool {
        self.fetches.contains_key(&req)
    }

    /// Whether the browser cancelled the pending fetch `req`.
    pub fn is_cancelled(&self, req: ReqId) -> bool {
        self.fetches.get(&req).is_some_and(|f| f.cancelled)
    }

    /// The fetch a body stream belongs to.
    pub fn body_request(&self, body: BodyId) -> Option<ReqId> {
        self.bodies.get(&body).copied()
    }

    /// Records `msg`, which the browser is about to send.
    pub fn note_sent(&mut self, msg: &ToNet) -> Result<(), SendRefused> {
        match msg {
            ToNet::Fetch {
                req, destination, ..
            } => {
                if self.fetches.contains_key(req) {
                    return Err(SendRefused("request id already pending"));
                }
                if self.fetches.len() >= MAX_PENDING_FETCHES {
                    return Err(SendRefused("too many pending fetches"));
                }
                self.fetches.insert(
                    *req,
                    PendingFetch {
                        destination: *destination,
                        body: None,
                        cancelled: false,
                        received: 0,
                    },
                );
            }
            ToNet::Cancel(req) => {
                // Cancelling a fetch whose terminal message is already queued is a harmless race.
                if let Some(f) = self.fetches.get_mut(req) {
                    f.cancelled = true;
                }
            }
            ToNet::ClearData { .. } | ToNet::SetDocumentCookie { .. } => {}
        }
        Ok(())
    }

    /// Checks `msg` against the channel state and updates it.
    pub fn accept(&mut self, msg: &FromNet) -> Result<(), BadMessage> {
        match msg {
            FromNet::Response {
                req, status, body, ..
            } => {
                let Some(f) = self.fetches.get_mut(req) else {
                    return Err(BadMessage::NotOwned("request"));
                };
                if f.body.is_some() {
                    return Err(BadMessage::WrongState("second response"));
                }
                if !(100..=999).contains(status) {
                    return Err(BadMessage::WrongState("status out of range"));
                }
                if self.bodies.contains_key(body) {
                    return Err(BadMessage::WrongState("body id already open"));
                }
                f.body = Some(*body);
                self.bodies.insert(*body, *req);
                Ok(())
            }
            FromNet::BodyChunk { body, bytes } => {
                if !self.bodies.contains_key(body) {
                    return Err(BadMessage::NotOwned("body"));
                }
                if let Bytes::Shared { len, .. } = bytes
                    && *len > MAX_SHARED_CHUNK
                {
                    return Err(BadMessage::Quota("shared chunk size"));
                }
                Ok(())
            }
            FromNet::BodyEnd { body } => {
                let Some(req) = self.bodies.remove(body) else {
                    return Err(BadMessage::NotOwned("body"));
                };
                self.fetches.remove(&req);
                Ok(())
            }
            FromNet::Failed { req, .. } => {
                let Some(f) = self.fetches.remove(req) else {
                    return Err(BadMessage::NotOwned("request"));
                };
                if let Some(body) = f.body {
                    self.bodies.remove(&body);
                }
                Ok(())
            }
            FromNet::DownloadProgress {
                req,
                received,
                total,
            } => {
                let Some(f) = self.fetches.get_mut(req) else {
                    return Err(BadMessage::NotOwned("request"));
                };
                if f.destination != Destination::Download {
                    return Err(BadMessage::WrongState(
                        "progress for a fetch that is not a download",
                    ));
                }
                if total.is_some_and(|t| *received > t) {
                    return Err(BadMessage::WrongState("progress past the total size"));
                }
                if *received < f.received {
                    return Err(BadMessage::WrongState("progress went backwards"));
                }
                f.received = *received;
                Ok(())
            }
            // A report about the process, not about a request: shown, never trusted.
            FromNet::SandboxStatus(_) => Ok(()),
            FromNet::SiteCookies { req, .. } | FromNet::DocumentCookies { req, .. } => {
                let Some(f) = self.fetches.get(req) else {
                    return Err(BadMessage::NotOwned("request"));
                };
                if f.destination != Destination::Document {
                    return Err(BadMessage::WrongState(
                        "cookie state of a non-document fetch",
                    ));
                }
                if f.body.is_some() {
                    return Err(BadMessage::WrongState("cookie state after the response"));
                }
                Ok(())
            }
        }
    }

    /// Decodes `frame` as a [`FromNet`] and [`accept`](Self::accept)s it.
    pub fn accept_frame(&mut self, frame: &Frame) -> Result<FromNet, BadMessage> {
        let msg = frame.message::<FromNet>()?;
        self.accept(&msg)?;
        Ok(msg)
    }

    /// Checks the state's own invariants. For tests and fuzz targets.
    #[doc(hidden)]
    pub fn check_invariants(&self) -> Result<(), &'static str> {
        if self.fetches.len() > MAX_PENDING_FETCHES || self.bodies.len() > self.fetches.len() {
            return Err("tables too large");
        }
        for (body, req) in &self.bodies {
            if self.fetches.get(req).and_then(|f| f.body) != Some(*body) {
                return Err("body table disagrees with the fetch table");
            }
        }
        Ok(())
    }
}
